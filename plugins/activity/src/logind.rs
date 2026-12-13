//! systemd-logind monitoring for lock / unlock / sleep boundaries.
//!
//! Connects to the system bus and subscribes to the session object's
//! `Lock` / `Unlock` signals plus the manager's `PrepareForSleep` signal,
//! and snapshots the session's `IdleHint` / `LockedHint` as initial state.

use anyhow::{Context, Result};
use zbus::Connection;

/// Logind-derived state transitions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LogindEvent {
    /// Session got locked (org.freedesktop.login1.Session.Lock).
    Locked,
    /// Session got unlocked.
    Unlocked,
    /// System is about to sleep.
    Sleep,
    /// System woke up.
    Wake,
}

/// Initial hints from the session object at startup.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LogindHints {
    pub idle: bool,
    pub locked: bool,
}

/// The caller's logind session object path.
///
/// Uses `XDG_SESSION_ID` when available (most reliable), falling back to
/// the `auto` alias logind resolves to the caller's session.
fn session_path() -> String {
    if let Ok(session_id) = std::env::var("XDG_SESSION_ID") {
        return format!("/org/freedesktop/login1/session/{session_id}");
    }
    "/org/freedesktop/login1/session/auto".to_string()
}

/// Snapshot `IdleHint` / `LockedHint` for the caller's session.
pub async fn initial_hints(conn: &Connection) -> LogindHints {
    let path_str = session_path();
    let Ok(path) = zbus::zvariant::ObjectPath::try_from(path_str.as_str()) else {
        return LogindHints::default();
    };
    let proxy = zbus::Proxy::new(
        conn,
        "org.freedesktop.login1",
        path,
        "org.freedesktop.login1.Session",
    )
    .await;
    let Ok(proxy) = proxy else {
        log::warn!("[activity/logind] session proxy unavailable");
        return LogindHints::default();
    };
    let idle = proxy.get_property::<bool>("IdleHint").await.unwrap_or(false);
    let locked = proxy
        .get_property::<bool>("LockedHint")
        .await
        .unwrap_or(false);
    LogindHints { idle, locked }
}

/// Subscribe to lock / sleep signals. Returns initial hints plus a receiver
/// for subsequent events. The monitor lives on the provided connection.
pub async fn spawn_logind_monitor(
    conn: &Connection,
) -> Result<(LogindHints, flume::Receiver<LogindEvent>)> {
    use futures_util::StreamExt;

    let hints = initial_hints(conn).await;
    let path = session_path();

    let session_proxy = zbus::Proxy::new(
        conn,
        "org.freedesktop.login1",
        zbus::zvariant::ObjectPath::try_from(path.as_str()).context("session path")?,
        "org.freedesktop.login1.Session",
    )
    .await
    .context("session proxy")?;

    let manager_proxy = zbus::Proxy::new(
        conn,
        "org.freedesktop.login1",
        zbus::zvariant::ObjectPath::try_from("/org/freedesktop/login1").context("manager path")?,
        "org.freedesktop.login1.Manager",
    )
    .await
    .context("manager proxy")?;

    let (tx, rx) = flume::unbounded::<LogindEvent>();

    let mut lock_stream = session_proxy.receive_signal("Lock").await?;
    let mut unlock_stream = session_proxy.receive_signal("Unlock").await?;
    let mut sleep_stream = manager_proxy.receive_signal("PrepareForSleep").await?;

    tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(_) = lock_stream.next() => {
                    if tx.send(LogindEvent::Locked).is_err() { return; }
                    log::info!("[activity/logind] locked");
                }
                Some(_) = unlock_stream.next() => {
                    if tx.send(LogindEvent::Unlocked).is_err() { return; }
                    log::info!("[activity/logind] unlocked");
                }
                Some(msg) = sleep_stream.next() => {
                    // PrepareForSleep args: (start: bool). true = going down.
                    let start: bool = msg
                        .body()
                        .deserialize::<(bool,)>()
                        .map(|(b,)| b)
                        .unwrap_or(false);
                    let event = if start { LogindEvent::Sleep } else { LogindEvent::Wake };
                    log::info!("[activity/logind] sleep={start}");
                    if tx.send(event).is_err() { return; }
                }
                else => {
                    log::warn!("[activity/logind] signal streams ended");
                    return;
                }
            }
        }
    });

    Ok((hints, rx))
}
