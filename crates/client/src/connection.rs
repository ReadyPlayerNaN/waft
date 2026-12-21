//! Client for communicating with the central waft daemon.
//!
//! `WaftClient` connects to ONE central daemon socket and uses entity-based
//! subscriptions. The write path uses a dedicated OS thread with
//! `std::sync::mpsc` so that sends from the application main thread wake immediately
//! via OS condvar, bypassing the tokio scheduler entirely. The read path is a
//! tokio task that forwards `AppNotification` messages via a flume channel.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;
use uuid::Uuid;
use waft_protocol::transport::write_framed;
use waft_protocol::{
    AppMessage, AppNotification, CAP_DERIVED_ENTITY_TYPE, CAP_HANDSHAKE, CAP_SCHEMA_METADATA,
    CAP_STATUS_COMPLETE, CAP_STRUCTURED_ERRORS, HandshakeMessage, Hello, HelloAck,
    PROTOCOL_VERSION, TransportError,
};

/// Default timeout for a single connection attempt (5 seconds).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum allowed frame size (10 MB), matching waft_protocol.
const MAX_FRAME_SIZE: usize = 10 * 1024 * 1024;

/// D-Bus well-known name of the waft daemon.
pub(crate) const DAEMON_DBUS_NAME: &str = "org.waft.Daemon";

/// Delay between reconnection attempts after the daemon disconnects.
pub(crate) const RECONNECT_INTERVAL: Duration = Duration::from_secs(1);

/// Errors that can occur during WaftClient operations.
#[derive(Debug)]
pub enum WaftClientError {
    /// Failed to connect to daemon socket.
    ConnectionFailed(std::io::Error),
    /// Connection attempt timed out.
    Timeout,
    /// Transport framing error.
    Transport(TransportError),
    /// Daemon disconnected.
    Disconnected,
    /// Daemon socket does not exist.
    SocketNotFound,
}

impl std::fmt::Display for WaftClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WaftClientError::ConnectionFailed(e) => write!(f, "connection failed: {e}"),
            WaftClientError::Timeout => write!(f, "connection timed out"),
            WaftClientError::Transport(e) => write!(f, "transport error: {e}"),
            WaftClientError::Disconnected => write!(f, "daemon disconnected"),
            WaftClientError::SocketNotFound => write!(f, "daemon socket not found"),
        }
    }
}

impl std::error::Error for WaftClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WaftClientError::ConnectionFailed(e) => Some(e),
            WaftClientError::Transport(e) => Some(e),
            _ => None,
        }
    }
}

/// Client for the central waft daemon.
///
/// Safe to call `subscribe`, `request_status`, and `trigger_action` from the
/// GTK main thread -- all writes go through a dedicated OS thread.
pub struct WaftClient {
    write_tx: std::sync::mpsc::Sender<AppMessage>,
}

impl WaftClient {
    /// Connect to the waft daemon socket.
    ///
    /// Returns a `(WaftClient, flume::Receiver<AppNotification>)` pair. The
    /// receiver delivers notifications from the daemon and should be consumed
    /// in `glib::spawn_future_local`.
    pub async fn connect() -> Result<(Self, flume::Receiver<AppNotification>), WaftClientError> {
        let socket_path = daemon_socket_path()?;

        if !socket_path.exists() {
            return Err(WaftClientError::SocketNotFound);
        }

        // Connect with tokio for async timeout support
        let stream = timeout(CONNECT_TIMEOUT, UnixStream::connect(&socket_path))
            .await
            .map_err(|_| WaftClientError::Timeout)?
            .map_err(WaftClientError::ConnectionFailed)?;

        let mut stream = stream;
        perform_handshake(&mut stream, "waft-client").await?;

        // Convert to std for splitting into independent read/write handles
        let std_stream = stream
            .into_std()
            .map_err(WaftClientError::ConnectionFailed)?;
        let read_std = std_stream
            .try_clone()
            .map_err(WaftClientError::ConnectionFailed)?;

        // Read handle: convert back to tokio for async reading
        let read_stream =
            UnixStream::from_std(read_std).map_err(WaftClientError::ConnectionFailed)?;

        // Write handle: stays as std, used by dedicated OS thread
        std_stream
            .set_nonblocking(true)
            .map_err(WaftClientError::ConnectionFailed)?;
        let mut write_stream = std_stream;

        // Spawn writer OS thread: wakes immediately via condvar when GTK thread sends
        let (write_tx, write_rx) = std::sync::mpsc::channel::<AppMessage>();
        std::thread::Builder::new()
            .name("waft-daemon-writer".to_string())
            .spawn(move || {
                while let Ok(msg) = write_rx.recv() {
                    let mut buffer = Vec::new();
                    if write_framed(&mut buffer, &msg).is_err() {
                        log::warn!("[waft-client] serialization failed, stopping writer");
                        break;
                    }
                    if write_with_poll(&mut write_stream, &buffer).is_err() {
                        log::warn!("[waft-client] write failed, stopping writer");
                        break;
                    }
                }
                log::debug!("[waft-client] writer thread exiting");
            })
            .map_err(WaftClientError::ConnectionFailed)?;

        // Spawn read task: forwards incoming notifications via flume
        let (notification_tx, notification_rx) = flume::unbounded::<AppNotification>();
        tokio::spawn(async move {
            let mut read_stream = read_stream;
            loop {
                match read_notification(&mut read_stream).await {
                    Ok(notification) => {
                        if notification_tx.send(notification).is_err() {
                            break; // receiver dropped
                        }
                    }
                    Err(WaftClientError::Disconnected) => {
                        log::info!("[waft-client] daemon disconnected");
                        break;
                    }
                    Err(e) => {
                        log::warn!("[waft-client] read error: {e}");
                        break;
                    }
                }
            }
            log::debug!("[waft-client] read task stopped");
        });

        Ok((Self { write_tx }, notification_rx))
    }

    /// Subscribe to updates for an entity type.
    ///
    /// Safe to call from the GTK main thread.
    pub fn subscribe(&self, entity_type: &str) {
        let msg = AppMessage::Subscribe {
            entity_type: entity_type.to_string(),
        };
        if let Err(e) = self.write_tx.send(msg) {
            log::warn!("[waft-client] failed to send Subscribe: {e}");
        }
    }

    /// Request cached entity state for an entity type.
    ///
    /// The daemon responds with `EntityUpdated` for each cached entity of
    /// the given type. Use after subscribing to populate initial UI state
    /// when reconnecting to a running daemon.
    ///
    /// Safe to call from the GTK main thread.
    pub fn request_status(&self, entity_type: &str) {
        let msg = AppMessage::Status {
            entity_type: entity_type.to_string(),
        };
        if let Err(e) = self.write_tx.send(msg) {
            log::warn!("[waft-client] failed to send Status: {e}");
        }
    }

    /// Trigger an action on a specific entity.
    ///
    /// Returns the action ID that can be matched against `ActionSuccess`/`ActionError`
    /// notifications from the daemon.
    ///
    /// Safe to call from the GTK main thread.
    pub fn trigger_action(
        &self,
        urn: waft_protocol::Urn,
        action: &str,
        params: serde_json::Value,
    ) -> Uuid {
        let action_id = Uuid::new_v4();
        self.trigger_action_with_id(urn, action, params, action_id)
    }

    /// Trigger an action using a caller-provided action id.
    pub fn trigger_action_with_id(
        &self,
        urn: waft_protocol::Urn,
        action: &str,
        params: serde_json::Value,
        action_id: Uuid,
    ) -> Uuid {
        self.trigger_action_with_timeout(urn, action, params, action_id, None)
    }

    /// Trigger an action with an explicit daemon-side deadline in milliseconds.
    pub fn trigger_action_with_timeout(
        &self,
        urn: waft_protocol::Urn,
        action: &str,
        params: serde_json::Value,
        action_id: Uuid,
        timeout_ms: Option<u64>,
    ) -> Uuid {
        let msg = AppMessage::TriggerAction {
            urn,
            action: action.to_string(),
            action_id,
            params,
            timeout_ms,
        };
        if let Err(e) = self.write_tx.send(msg) {
            log::warn!("[waft-client] failed to send TriggerAction: {e}");
        }
        action_id
    }
}

/// Resolve the daemon socket path.
///
/// Default: `$XDG_RUNTIME_DIR/waft/daemon.sock`
/// Override: `WAFT_DAEMON_SOCKET` environment variable — full path to the
/// socket file, mirroring the plugin-side override in
/// `waft_plugin::runtime::daemon_socket_path`.
pub(crate) fn daemon_socket_path() -> Result<PathBuf, WaftClientError> {
    if let Ok(custom) = std::env::var("WAFT_DAEMON_SOCKET") {
        return Ok(PathBuf::from(custom));
    }

    let runtime_dir =
        std::env::var("XDG_RUNTIME_DIR").map_err(|_| WaftClientError::SocketNotFound)?;
    let mut path = PathBuf::from(runtime_dir);
    path.push("waft");
    path.push("daemon.sock");
    Ok(path)
}

/// Request D-Bus activation for the waft daemon.
///
/// Asks the D-Bus broker to start the service identified by `org.waft.Daemon`.
/// The broker looks up the corresponding `.service` file and spawns the binary.
pub(crate) async fn request_dbus_activation() -> Result<(), Box<dyn std::error::Error>> {
    let conn = zbus::Connection::session().await?;
    let dbus_proxy = zbus::fdo::DBusProxy::new(&conn).await?;

    // StartServiceByName(name, flags) -> returns a status code
    // flags=0 means no special flags
    dbus_proxy
        .start_service_by_name(DAEMON_DBUS_NAME.try_into()?, 0)
        .await?;

    Ok(())
}

/// Write a buffer to a non-blocking socket, using `libc::poll` to wait for
/// writability if the kernel buffer is full.
fn write_with_poll(stream: &mut std::os::unix::net::UnixStream, buf: &[u8]) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;

    let mut written = 0;
    while written < buf.len() {
        match stream.write(&buf[written..]) {
            Ok(n) => written += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let mut pollfd = libc::pollfd {
                    fd: stream.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                };
                // Safety: single pollfd, valid fd, bounded timeout
                #[allow(unsafe_code)]
                let ret = unsafe { libc::poll(&mut pollfd, 1, 5000) };
                if ret < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if ret == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "poll timeout waiting for socket writability",
                    ));
                }
            }
            Err(e) => return Err(e),
        }
    }
    stream.flush()
}

async fn perform_handshake(
    stream: &mut UnixStream,
    implementation: &str,
) -> Result<HelloAck, WaftClientError> {
    let hello = HandshakeMessage::Hello(Hello::app(
        implementation.to_string(),
        PROTOCOL_VERSION,
        vec![
            CAP_HANDSHAKE.to_string(),
            CAP_STRUCTURED_ERRORS.to_string(),
            CAP_DERIVED_ENTITY_TYPE.to_string(),
            CAP_STATUS_COMPLETE.to_string(),
            CAP_SCHEMA_METADATA.to_string(),
        ],
    ).from_local_session());
    let payload = serde_json::to_vec(&hello)
        .map_err(|e| WaftClientError::Transport(TransportError::Serialization(e)))?;
    let len = payload.len() as u32;
    stream
        .write_all(&len.to_be_bytes())
        .await
        .map_err(WaftClientError::ConnectionFailed)?;
    stream
        .write_all(&payload)
        .await
        .map_err(WaftClientError::ConnectionFailed)?;

    let msg = read_handshake(stream).await?;
    match msg {
        HandshakeMessage::HelloAck(ack) => Ok(ack),
        HandshakeMessage::HelloError(err) => Err(WaftClientError::Transport(TransportError::Io(
            std::io::Error::other(format!(
                "daemon handshake rejected client: {}",
                err.error.message
            )),
        ))),
        other => Err(WaftClientError::Transport(TransportError::Io(
            std::io::Error::other(format!("unexpected handshake response: {other:?}")),
        ))),
    }
}

async fn read_handshake(
    reader: &mut (impl AsyncReadExt + Unpin),
) -> Result<HandshakeMessage, WaftClientError> {
    let mut len_bytes = [0u8; 4];
    match reader.read_exact(&mut len_bytes).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(WaftClientError::Disconnected);
        }
        Err(e) => return Err(WaftClientError::ConnectionFailed(e)),
    }

    let len = u32::from_be_bytes(len_bytes) as usize;
    if len > MAX_FRAME_SIZE {
        return Err(WaftClientError::Transport(TransportError::FrameTooLarge(
            len,
        )));
    }

    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            WaftClientError::Disconnected
        } else {
            WaftClientError::ConnectionFailed(e)
        }
    })?;

    serde_json::from_slice(&payload)
        .map_err(|e| WaftClientError::Transport(TransportError::Serialization(e)))
}

/// Read a framed `AppNotification` from the async reader.
async fn read_notification(
    reader: &mut (impl AsyncReadExt + Unpin),
) -> Result<AppNotification, WaftClientError> {
    let mut len_bytes = [0u8; 4];
    match reader.read_exact(&mut len_bytes).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(WaftClientError::Disconnected);
        }
        Err(e) => return Err(WaftClientError::ConnectionFailed(e)),
    }

    let len = u32::from_be_bytes(len_bytes) as usize;
    if len > MAX_FRAME_SIZE {
        return Err(WaftClientError::Transport(TransportError::FrameTooLarge(
            len,
        )));
    }

    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            WaftClientError::Disconnected
        } else {
            WaftClientError::ConnectionFailed(e)
        }
    })?;

    let notification: AppNotification = serde_json::from_slice(&payload)
        .map_err(|e| WaftClientError::Transport(TransportError::Serialization(e)))?;

    Ok(notification)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display() {
        let err = WaftClientError::Timeout;
        assert_eq!(err.to_string(), "connection timed out");

        let err = WaftClientError::SocketNotFound;
        assert_eq!(err.to_string(), "daemon socket not found");

        let err = WaftClientError::Disconnected;
        assert_eq!(err.to_string(), "daemon disconnected");
    }

    // One test owning the process env. These used to be two separate
    // tests racing in parallel threads on the SHARED env: the reader
    // checked `XDG_RUNTIME_DIR` and then read it again inside
    // `daemon_socket_path`, so a concurrent remove/re-add between the
    // two reads sent it down the wrong assert branch (flaked ~1 in 15
    // full-workspace runs). Never split env-mutating and env-reading
    // checks into parallel tests.
    #[test]
    #[allow(unsafe_code)]
    fn socket_path_env_handling() {
        let saved = std::env::var("XDG_RUNTIME_DIR").ok();

        // Runtime dir present -> socket lives under waft/
        let dir = std::path::Path::new("/run/user/4242");
        // Safety: test-only, env owned by this test
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", dir) };
        let path = daemon_socket_path().expect("path with runtime dir set");
        assert!(path.to_string_lossy().contains("waft/daemon.sock"));

        // Runtime dir missing -> SocketNotFound
        // Safety: test-only, env owned by this test
        unsafe { std::env::remove_var("XDG_RUNTIME_DIR") };
        let result = daemon_socket_path();
        assert!(matches!(result, Err(WaftClientError::SocketNotFound)));

        // Restore exactly what was there before (also when absent).
        if let Some(dir) = saved {
            // Safety: test-only, env owned by this test
            unsafe { std::env::set_var("XDG_RUNTIME_DIR", dir) };
        } else {
            // Safety: test-only, env owned by this test
            unsafe { std::env::remove_var("XDG_RUNTIME_DIR") };
        }
    }
}
