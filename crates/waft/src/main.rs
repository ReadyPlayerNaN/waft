mod action_tracker;
mod cli;
mod commands_command;
mod connection;
mod crash_tracker;
mod daemon;
mod plugin_discovery;
mod plugin_host;
mod plugin_spawner;
mod project_command;
mod project_workspace;
mod protocol_command;
mod query_command;
mod registry;
mod socket_io;

use std::path::PathBuf;

use clap::Parser;
use cli::{Cli, Command, PluginCommand, ProjectCommand};
use daemon::WaftDaemon;
use log::info;

/// Well-known D-Bus name for the waft daemon.
const DBUS_NAME: &str = "org.waft.Daemon";

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let cli = Cli::parse();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    match cli.command {
        None => run_daemon(true)?,
        Some(Command::Daemon) => run_daemon(false)?,
        Some(Command::Plugin { command }) => match command {
            PluginCommand::Ls => {
                plugin_discovery::print_plugin_list(cli.json);
            }
            PluginCommand::Describe { name } => {
                plugin_discovery::print_plugin_description(&name, cli.json);
            }
        },
        Some(Command::Project { command }) => match command {
            ProjectCommand::Run { name, cmd } => project_command::run(&name, &cmd),
            ProjectCommand::Activate { name } => project_command::activate(&name),
            ProjectCommand::TrackWorkspace { state, workspace } => {
                project_workspace::track(&state, &workspace)?;
            }
            ProjectCommand::Ls => project_command::ls(cli.json),
            ProjectCommand::Close { name } => project_command::close(&name),
            ProjectCommand::Exec { name, cmd } => project_command::exec(&name, &cmd),
            ProjectCommand::Open { name, args } => project_command::open(&name, &args),
        },
        Some(Command::Commands {
            filter,
            run,
            refresh,
        }) => {
            commands_command::run(cli.json, filter.as_deref(), run, refresh);
        }
        Some(Command::Protocol {
            entity_type,
            domain,
            verbose,
        }) => {
            protocol_command::run(cli.json, verbose, entity_type.as_deref(), domain.as_deref());
        }
        Some(Command::Query {
            entity_type,
            start,
            timeout_ms,
        }) => {
            query_command::run(cli.json, entity_type.as_deref(), start, timeout_ms);
        }
    }

    Ok(())
}

fn run_daemon(session_startup: bool) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        // Register on the session bus so clients can discover us and
        // D-Bus activation can auto-start the daemon. A failure here means
        // another instance already owns the name — refuse to start rather
        // than running headless and racing the existing daemon.
        let dbus_conn = match register_dbus_name().await? {
            Some(conn) => conn,
            None if session_startup && std::env::var_os("WAYLAND_DISPLAY").is_some() => {
                // A compositor's spawn-at-startup hook may run after user services.
                // Confirm a compatible router; do not take its name or replace its socket.
                tokio::time::timeout(std::time::Duration::from_secs(3),socket_io::connect_daemon()).await??;
                return Ok(());
            }
            None => return Err("org.waft.Daemon already has an owner".into()),
        };
        info!("registered as {DBUS_NAME} on session bus");

        let socket_path = daemon_socket_path()?;

        info!("starting daemon at {}", socket_path.display());

        let mut daemon = WaftDaemon::new(&socket_path)?;
        daemon.start_user_services();

        // Exit cleanly on SIGTERM/SIGINT instead of dying from the signal:
        // systemd keeps units that died from a signal in the failed state,
        // which blocks later D-Bus re-activation until reset-failed. A clean
        // exit leaves the unit restartable on the next activation request.
        let mut sigterm = tokio::signal::unix::signal(
            tokio::signal::unix::SignalKind::terminate(),
        )?;
        let mut sigint =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;

        tokio::select! {
            result = daemon.run() => {
                result?;
            }
            _ = sigterm.recv() => {
                info!("received SIGTERM, shutting down cleanly");
            }
            _ = sigint.recv() => {
                info!("received SIGINT, shutting down cleanly");
            }
        }

        // Keep the D-Bus connection alive for the daemon's lifetime
        drop(dbus_conn);

        Ok(())
    })
}

/// Detect whether a daemon is already listening on the given socket path.
///
/// Returns:
/// - `Ok(true)`  — file is present and a process accepts connections (live daemon).
/// - `Ok(false)` — file is missing, or present but refuses connections (orphan).
/// - `Err(_)`    — the probe itself failed (permission denied, etc.).
fn probe_existing_listener(path: &std::path::Path) -> std::io::Result<bool> {
    use std::io::ErrorKind;

    match std::os::unix::net::UnixStream::connect(path) {
        Ok(_) => Ok(true),
        Err(e) => match e.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => Ok(false),
            _ => Err(e),
        },
    }
}

/// Request the well-known D-Bus name on the session bus.
///
/// Returns the connection handle (must be kept alive). Fails if another
/// instance already owns the name.
async fn register_dbus_name() -> Result<Option<zbus::Connection>, Box<dyn std::error::Error + Send + Sync>>
{
    let conn = zbus::Connection::session().await?;

    let well_known_name = zbus::names::WellKnownName::try_from(DBUS_NAME)?;

    // Request the name with DoNotQueue — fail immediately if already taken
    let reply = match conn
        .request_name_with_flags(
            well_known_name,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        )
        .await { Ok(reply)=>reply, Err(zbus::Error::NameTaken)=>return Ok(None), Err(error)=>return Err(error.into()) };

    match reply {
        zbus::fdo::RequestNameReply::PrimaryOwner | zbus::fdo::RequestNameReply::AlreadyOwner => Ok(Some(conn)),
        zbus::fdo::RequestNameReply::Exists => Ok(None),
        other => Err(format!(
            "could not acquire D-Bus name {DBUS_NAME}: {other:?} (another instance running?)"
        )
        .into()),
    }
}

/// Resolve the socket path the daemon binds.
///
/// Default: `$XDG_RUNTIME_DIR/waft/daemon.sock`
/// Override: `WAFT_DAEMON_SOCKET` environment variable — full path to the
/// socket file, mirroring the plugin-side override in
/// `waft_plugin::runtime::daemon_socket_path`. Lets isolated test runs bind
/// elsewhere without redirecting `XDG_RUNTIME_DIR` (which other components
/// resolve independently).
fn daemon_socket_path() -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    let path = match std::env::var("WAFT_DAEMON_SOCKET") {
        Ok(custom) => {
            let path = PathBuf::from(custom);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            path
        }
        Err(_) => {
            let runtime_dir =
                std::env::var("XDG_RUNTIME_DIR").map_err(|_| "XDG_RUNTIME_DIR not set")?;
            let mut path = PathBuf::from(runtime_dir);
            path.push("waft");
            std::fs::create_dir_all(&path)?;
            path.push("daemon.sock");
            path
        }
    };

    // Probe before unlinking: if a real daemon is listening, refuse to clobber
    // its socket. Only remove the file when it's an orphan from a previous run.
    if path.exists() {
        if probe_existing_listener(&path)? {
            return Err(format!(
                "another waft daemon is already listening on {}",
                path.display()
            )
            .into());
        }
        std::fs::remove_file(&path)?;
    }

    Ok(path)
}
