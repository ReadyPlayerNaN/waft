//! Hermetic private D-Bus session bus for integration tests.
//!
//! Spawns `dbus-daemon` with an explicit configuration that listens on a
//! private socket and deliberately omits `<standard_session_servicedirs/>`.
//!
//! A default `dbus-daemon --session` inherits the host service directories,
//! so any test that triggers D-Bus activation (`StartServiceByName`, or a
//! plugin recovery path that nudges activation) can start real host services
//! — for example `org.gnome.OnlineAccounts` — inside the supposedly isolated
//! test bus. Test outcomes then depend on host-installed software and
//! activation timing. With this configuration activation always fails fast
//! with `ServiceUnknown`, keeping fixtures deterministic on any host.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// Deadline for the daemon to announce its address on stdout.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

/// A private session bus with no host service directories.
///
/// `address` is the `unix:path=...` string accepted by
/// `zbus::connection::Builder::address`. The daemon is killed on drop, but
/// tests should [`stop`](TestBus::stop) it explicitly to reap the process.
pub struct TestBus {
    child: Child,
    pub address: String,
    config_path: PathBuf,
    _dir: tempfile::TempDir,
}

impl TestBus {
    /// Spawn a private session bus that cannot activate host services.
    pub async fn start() -> Self {
        let dir = tempfile::tempdir().expect("private bus directory");
        let bus_path = dir.path().join("bus");
        let config_path = dir.path().join("bus.conf");
        std::fs::write(&config_path, bus_config(&bus_path)).expect("write private bus config");

        let address = format!("unix:path={}", bus_path.display());
        let child = spawn_bus(&config_path).await;
        Self {
            child,
            address,
            config_path,
            _dir: dir,
        }
    }

    /// Kill and replace the daemon process, keeping the same socket path.
    pub async fn restart(&mut self) {
        self.kill_and_reap().await;
        self.child = spawn_bus(&self.config_path).await;
    }

    /// Kill and reap the daemon; the temporary directory is removed on drop.
    pub async fn stop(mut self) {
        self.kill_and_reap().await;
    }

    async fn kill_and_reap(&mut self) {
        self.child.kill().await.expect("kill private bus");
        self.child.wait().await.expect("reap private bus");
    }
}

async fn spawn_bus(config_path: &Path) -> Child {
    let mut child = Command::new("dbus-daemon")
        .arg("--nofork")
        .arg("--print-address=1")
        .arg(format!("--config-file={}", config_path.display()))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("dbus-daemon required for private test bus");

    // The address is printed once the bus is listening; reading it doubles
    // as the readiness barrier.
    let mut lines = BufReader::new(child.stdout.take().expect("bus stdout")).lines();
    tokio::time::timeout(STARTUP_TIMEOUT, lines.next_line())
        .await
        .expect("bus startup deadline")
        .expect("bus address line")
        .expect("bus address");
    child
}

/// Stock session-bus policy without the host service directory scan.
fn bus_config(bus_path: &Path) -> String {
    format!(
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
  "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={bus}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <!-- Allow everything to be sent -->
    <allow send_destination="*" eavesdrop="true"/>
    <!-- Allow everything to be received -->
    <allow eavesdrop="true"/>
    <!-- Allow anyone to own anything -->
    <allow own="*"/>
  </policy>
</busconfig>
"#,
        bus = bus_path.display(),
    )
}
