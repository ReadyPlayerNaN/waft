use std::path::PathBuf;

use tempfile::TempDir;
use tokio::task::JoinHandle;
use waft::WaftDaemon;

/// A test daemon instance that runs on a temporary Unix socket.
///
/// Sets `WAFT_DAEMON_DIR` to an empty directory so no plugins are discovered.
/// The daemon is spawned as a tokio task and can be shut down by aborting it.
pub struct TestDaemon {
    pub socket_path: PathBuf,
    task: JoinHandle<()>,
    // Keep TempDir alive so the directory (and socket) are not removed.
    _socket_dir: TempDir,
    _plugin_dir: TempDir,
}

impl TestDaemon {
    /// Start a new test daemon on a temporary Unix socket.
    ///
    /// The daemon discovers no plugins (empty `WAFT_DAEMON_DIR`).
    /// The socket is ready for connections immediately after this returns.
    pub async fn start() -> Self {
        Self::start_inner(None).await
    }

    /// Start a test daemon with a discovery fixture: a fake plugin binary
    /// named `waft-{name}-daemon` whose `provides --describe` output is
    /// `manifest_json`. The fixture is written before the daemon builds its
    /// discovery cache. Use this when a test exercises daemon behavior that
    /// depends on manifest metadata (e.g. exclusive actions).
    pub async fn start_with_plugin_manifest(name: &str, manifest_json: &str) -> Self {
        let plugin_dir = TempDir::new().expect("failed to create temp dir for plugins");
        let fixture = plugin_dir.path().join(format!("waft-{name}-daemon"));
        let script = format!(
            "#!/bin/sh\nprintf '%s' '{}'\n",
            manifest_json
                .replace('\\', "\\\\")
                .replace('\'', "'\\''")
        );
        std::fs::write(&fixture, &script).expect("failed to write plugin fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o755))
                .expect("failed to chmod plugin fixture");
        }
        Self::start_inner(Some(plugin_dir)).await
    }

    async fn start_inner(fixture_plugin_dir: Option<TempDir>) -> Self {
        let socket_dir = TempDir::new().expect("failed to create temp dir for socket");
        let socket_path = socket_dir.path().join("daemon.sock");

        // Point WAFT_DAEMON_DIR to the (usually empty) temp directory so only
        // fixture plugins are discovered.
        let plugin_dir = fixture_plugin_dir
            .unwrap_or_else(|| TempDir::new().expect("failed to create temp dir for plugins"));
        // SAFETY: Tests run serialized via #[serial] so no concurrent env var mutation.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("WAFT_DAEMON_DIR", plugin_dir.path());
        }

        let daemon = WaftDaemon::new(&socket_path).expect("failed to create test WaftDaemon");

        // Spawn on a LocalSet because WaftDaemon::run() returns Box<dyn Error>
        // which is not Send. We use spawn_blocking + a dedicated runtime instead.
        let task = tokio::spawn(async {
            // WaftDaemon::run() returns Result<(), Box<dyn Error>> where the error
            // is not necessarily Send. We run it on the current runtime in a way
            // that handles the non-Send error locally.
            let result = daemon.run().await;
            if let Err(e) = result {
                log::warn!("[test-daemon] daemon exited with error: {e}");
            }
        });

        TestDaemon {
            socket_path,
            task,
            _socket_dir: socket_dir,
            _plugin_dir: plugin_dir,
        }
    }

    /// Shut down the daemon by aborting its task.
    pub async fn shutdown(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}
