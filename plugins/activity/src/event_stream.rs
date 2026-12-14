//! Niri event stream monitoring for activity tracking.
//!
//! Spawns `niri msg --json event-stream` on a background thread and sends
//! parsed focus / title / close events via a flume channel. Only the events
//! relevant to activity tracking are parsed; everything else is skipped.

use serde::Deserialize;
use std::process::Stdio;

/// A focused window as last known from the stream.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRef {
    pub id: u64,
    pub app_id: String,
    pub title: String,
    pub workspace_id: Option<u64>,
}

/// Events extracted from the niri event stream.
#[derive(Debug)]
pub enum NiriEvent {
    /// Startup snapshot of all windows (used to seed the focused window).
    WindowsChanged { windows: Vec<WindowInfo> },
    /// A window opened or changed state.
    WindowOpenedOrChanged { window: WindowInfo },
    /// A window closed.
    WindowClosed { id: u64 },
    /// Focus moved to the given window.
    WindowFocusChanged { id: u64 },
    /// The focused window's title changed.
    WindowTitleChanged { id: u64, title: String },
}

/// A single window snapshot from the stream.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct WindowInfo {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub workspace_id: Option<u64>,
    /// Owning process (from niri's window object); the project container
    /// attribution reads its `/proc/<pid>/cgroup`.
    #[serde(default)]
    pub pid: Option<i64>,
    #[serde(default, rename = "is_focused")]
    pub focused: bool,
}

#[derive(Debug, Deserialize)]
struct RawNiriEvent {
    #[serde(rename = "WindowsChanged")]
    windows_changed: Option<WindowsChangedPayload>,
    #[serde(rename = "WindowOpenedOrChanged")]
    window_opened_or_changed: Option<WindowOpenedOrChangedPayload>,
    #[serde(rename = "WindowClosed")]
    window_closed: Option<WindowClosedPayload>,
    #[serde(rename = "WindowFocusChanged")]
    window_focus_changed: Option<WindowFocusChangedPayload>,
    #[serde(rename = "WindowTitleChanged")]
    window_title_changed: Option<WindowTitleChangedPayload>,
}

#[derive(Debug, Deserialize)]
struct WindowsChangedPayload {
    windows: Vec<WindowInfo>,
}

#[derive(Debug, Deserialize)]
struct WindowOpenedOrChangedPayload {
    window: WindowInfo,
}

#[derive(Debug, Deserialize)]
struct WindowClosedPayload {
    id: u64,
}

#[derive(Debug, Deserialize)]
struct WindowFocusChangedPayload {
    id: u64,
}

#[derive(Debug, Deserialize)]
struct WindowTitleChangedPayload {
    id: u64,
    title: String,
}

/// Parse a single event-stream line. Public for tests.
pub fn parse_line(line: &str) -> Option<NiriEvent> {
    let raw: RawNiriEvent = serde_json::from_str(line.trim()).ok()?;
    if let Some(payload) = raw.windows_changed {
        return Some(NiriEvent::WindowsChanged { windows: payload.windows });
    }
    if let Some(payload) = raw.window_opened_or_changed {
        return Some(NiriEvent::WindowOpenedOrChanged { window: payload.window });
    }
    if let Some(payload) = raw.window_closed {
        return Some(NiriEvent::WindowClosed { id: payload.id });
    }
    if let Some(payload) = raw.window_focus_changed {
        return Some(NiriEvent::WindowFocusChanged { id: payload.id });
    }
    if let Some(payload) = raw.window_title_changed {
        return Some(NiriEvent::WindowTitleChanged { id: payload.id, title: payload.title });
    }
    None
}

/// Spawn the event stream monitoring thread. The thread respawns the child
/// process while it keeps getting dropped; it exits when the receiver side
/// is dropped. Sends a snapshot request result via the channel on each
/// (re)start.
pub fn spawn_event_stream() -> flume::Receiver<NiriEvent> {
    let (tx, rx) = flume::unbounded();

    std::thread::spawn(move || {
        use std::io::BufRead;

        log::info!("[activity] starting niri event stream");

        loop {
            let mut child = match std::process::Command::new("niri")
                .args(["msg", "--json", "event-stream"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    log::error!("[activity] failed to spawn event stream: {e}");
                    // Compositor missing - retry slowly until the receiver
                    // goes away.
                    for _ in 0..60 {
                        if tx.is_disconnected() {
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                    continue;
                }
            };

            let Some(stdout) = child.stdout.take() else {
                log::error!("[activity] event stream stdout unavailable");
                let _ = child.kill();
                let _ = child.wait();
                continue;
            };

            let reader = std::io::BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                let Some(event) = parse_line(&line) else {
                    continue;
                };
                if tx.send(event).is_err() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
            }

            // Stream ended: compositor restarted or died. Retry after a beat.
            let _ = child.kill();
            let _ = child.wait();
            log::warn!("[activity] event stream ended, retrying");
            for _ in 0..30 {
                if tx.is_disconnected() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
    });

    rx
}

/// Query the currently focused window via `niri msg --json focused-window`.
/// Blocking; run off the async context.
pub fn focused_window() -> Option<WindowInfo> {
    let output = std::process::Command::new("niri")
        .args(["msg", "--json", "focused-window"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_windows_changed_snapshot() {
        let json = r#"{"WindowsChanged":{"windows":[{"id":1,"title":"Claude Code","app_id":"Alacritty","workspace_id":1,"is_focused":true},{"id":2,"title":"Mozilla Firefox","app_id":"firefox","workspace_id":2,"is_focused":false}]}}"#;
        let event = parse_line(json).expect("parsed");
        match event {
            NiriEvent::WindowsChanged { windows } => {
                assert_eq!(windows.len(), 2);
                assert!(windows[0].focused);
                assert_eq!(windows[0].app_id, "Alacritty");
            }
            other => panic!("wrong event: {other:?}"),
        }
    }

    #[test]
    fn parse_focus_changed() {
        let event = parse_line(r#"{"WindowFocusChanged":{"id":7}}"#).expect("parsed");
        match event {
            NiriEvent::WindowFocusChanged { id } => assert_eq!(id, 7),
            other => panic!("wrong event: {other:?}"),
        }
    }

    #[test]
    fn parse_title_changed() {
        let event = parse_line(r#"{"WindowTitleChanged":{"id":7,"title":"New title"}}"#).expect("parsed");
        match event {
            NiriEvent::WindowTitleChanged { id, title } => {
                assert_eq!(id, 7);
                assert_eq!(title, "New title");
            }
            other => panic!("wrong event: {other:?}"),
        }
    }

    #[test]
    fn parse_window_closed() {
        let event = parse_line(r#"{"WindowClosed":{"id":9}}"#).expect("parsed");
        match event {
            NiriEvent::WindowClosed { id } => assert_eq!(id, 9),
            other => panic!("wrong event: {other:?}"),
        }
    }

    #[test]
    fn parse_window_opened() {
        let json = r#"{"WindowOpenedOrChanged":{"window":{"id":3,"title":"","app_id":"gedit","workspace_id":1,"is_focused":true}}}"#;
        let event = parse_line(json).expect("parsed");
        match event {
            NiriEvent::WindowOpenedOrChanged { window } => {
                assert_eq!(window.id, 3);
                assert!(window.focused);
            }
            other => panic!("wrong event: {other:?}"),
        }
    }

    #[test]
    fn parse_unknown_event_is_skipped() {
        assert!(parse_line(r#"{"WorkspaceActivated":{"id":2}}"#).is_none());
        assert!(parse_line("not json").is_none());
    }
}
