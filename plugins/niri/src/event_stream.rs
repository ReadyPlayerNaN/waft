//! Niri event stream monitoring.
//!
//! Spawns a `niri msg --json event-stream` process on a background thread
//! and sends parsed events via a flume channel.

use serde::Deserialize;
use std::process::Stdio;

/// Events extracted from the Niri event stream.
#[derive(Debug)]
pub enum NiriEvent {
    /// Full keyboard layout info (sent at startup and on config reload).
    KeyboardLayoutsChanged {
        names: Vec<String>,
        current_idx: usize,
    },
    /// Layout switch event (just the index).
    KeyboardLayoutSwitched { idx: usize },
    /// Config reloaded -- re-query outputs since display config may have changed.
    ConfigReloaded,
    /// Full window list snapshot (sent at startup and on any window change).
    WindowsChanged { windows: Vec<WindowInfo> },
}

/// A single window from the niri event stream.
#[derive(Debug, Clone, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub workspace_id: u64,
    #[serde(default, rename = "is_focused")]
    pub focused: bool,
}

/// Raw event from `niri msg --json event-stream`.
#[derive(Debug, Deserialize)]
struct RawNiriEvent {
    #[serde(rename = "KeyboardLayoutsChanged")]
    keyboard_layouts_changed: Option<KeyboardLayoutsChangedPayload>,
    #[serde(rename = "KeyboardLayoutSwitched")]
    keyboard_layout_switched: Option<KeyboardLayoutSwitchedPayload>,
    #[serde(rename = "ConfigLoaded")]
    config_loaded: Option<serde_json::Value>,
    #[serde(rename = "WindowsChanged")]
    windows_changed: Option<WindowsChangedPayload>,
    #[serde(rename="WindowOpenedOrChanged")] changed:Option<WindowDelta>,
    #[serde(rename="WindowClosed")] closed:Option<WindowId>,
    #[serde(rename="WindowFocusChanged")] focus:Option<WindowFocus>,
}

#[derive(Debug, Deserialize)]
struct WindowDelta {window:WindowInfo}
#[derive(Debug,Deserialize)] struct WindowId {id:u64}
#[derive(Debug,Deserialize)] struct WindowFocus {id:Option<u64>}
#[derive(Debug,Deserialize)]
struct WindowsChangedPayload {
    windows: Vec<WindowInfo>,
}

#[derive(Debug, Deserialize)]
struct KeyboardLayoutsChangedPayload {
    keyboard_layouts: LayoutsInfo,
}

#[derive(Debug, Deserialize)]
struct LayoutsInfo {
    names: Vec<String>,
    current_idx: usize,
}

#[derive(Debug, Deserialize)]
struct KeyboardLayoutSwitchedPayload {
    idx: usize,
}

/// Spawn the event stream monitoring thread.
///
/// Runs `niri msg --json event-stream` in a background thread and sends
/// parsed events through the returned flume receiver. The thread runs until
/// the process exits or the receiver is dropped.
pub fn spawn_event_stream() -> flume::Receiver<NiriEvent> {
    let (tx, rx) = flume::unbounded();

    std::thread::spawn(move || {
        use std::io::BufRead;

        log::info!("[niri] Starting event stream");

        let mut child = match std::process::Command::new("niri")
            .args(["msg", "--json", "event-stream"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                log::error!("[niri] Failed to spawn event stream: {e}");
                return;
            }
        };

        let Some(stdout) = child.stdout.take() else {
            log::error!("[niri] Failed to capture event stream stdout");
            return;
        };

        let reader = std::io::BufReader::new(stdout);

        let mut windows=std::collections::BTreeMap::new();
        for line in reader.lines() {
            let line = match line {
                Ok(l) => l,
                Err(e) => {
                    log::error!("[niri] Error reading event stream: {e}");
                    break;
                }
            };

            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            let raw: RawNiriEvent = match serde_json::from_str(line) {
                Ok(e) => e,
                Err(_) => {
                    // Unknown event type, skip silently (many events we don't care about)
                    continue;
                }
            };

            if let Some(payload) = raw.keyboard_layouts_changed {
                log::debug!(
                    "[niri] KeyboardLayoutsChanged: {} layouts, index {}",
                    payload.keyboard_layouts.names.len(),
                    payload.keyboard_layouts.current_idx
                );
                if tx
                    .send(NiriEvent::KeyboardLayoutsChanged {
                        names: payload.keyboard_layouts.names,
                        current_idx: payload.keyboard_layouts.current_idx,
                    })
                    .is_err()
                {
                    break;
                }
            } else if let Some(payload) = raw.keyboard_layout_switched {
                log::debug!("[niri] KeyboardLayoutSwitched: index {}", payload.idx);
                if tx
                    .send(NiriEvent::KeyboardLayoutSwitched { idx: payload.idx })
                    .is_err()
                {
                    break;
                }
            } else if raw.config_loaded.is_some() {
                log::debug!("[niri] ConfigLoaded: re-querying outputs");
                if tx.send(NiriEvent::ConfigReloaded).is_err() {
                    break;
                }
            } else {
                if let Some(payload)=raw.windows_changed{windows=payload.windows.into_iter().map(|w|(w.id,w)).collect();}else if let Some(p)=raw.changed{windows.insert(p.window.id,p.window);}else if let Some(p)=raw.closed{windows.remove(&p.id);}else if let Some(p)=raw.focus{for w in windows.values_mut(){w.focused=Some(w.id)==p.id;}}else{continue;}
                if tx
                    .send(NiriEvent::WindowsChanged {
                        windows: windows.values().cloned().collect(),
                    })
                    .is_err()
                {
                    break;
                }
            }
        }

        log::warn!("[niri] Event stream loop ended");
        let _ = child.kill();
        let _ = child.wait();
    });

    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_keyboard_layouts_changed() {
        let json = r#"{"KeyboardLayoutsChanged":{"keyboard_layouts":{"names":["English (US)","Czech"],"current_idx":1}}}"#;
        let event: RawNiriEvent = serde_json::from_str(json).expect("expected value");

        let payload = event
            .keyboard_layouts_changed
            .expect("Expected KeyboardLayoutsChanged");
        assert_eq!(payload.keyboard_layouts.current_idx, 1);
        assert_eq!(payload.keyboard_layouts.names.len(), 2);
    }

    #[test]
    fn test_parse_keyboard_layout_switched() {
        let json = r#"{"KeyboardLayoutSwitched":{"idx":1}}"#;
        let event: RawNiriEvent = serde_json::from_str(json).expect("expected value");

        let payload = event
            .keyboard_layout_switched
            .expect("Expected KeyboardLayoutSwitched");
        assert_eq!(payload.idx, 1);
    }

    #[test]
    fn test_parse_config_loaded() {
        let json = r#"{"ConfigLoaded":{}}"#;
        let event: RawNiriEvent = serde_json::from_str(json).expect("expected value");
        assert!(event.config_loaded.is_some());
    }

    #[test]
    fn test_parse_windows_changed() {
        let json = r#"{"WindowsChanged":{"windows":[{"id":1,"title":"Claude Code","app_id":"Alacritty","workspace_id":1,"is_focused":true},{"id":2,"title":"Mozilla Firefox","app_id":"firefox","workspace_id":2,"is_focused":false}]}}"#;
        let event: RawNiriEvent = serde_json::from_str(json).expect("expected value");
        let payload = event.windows_changed.expect("Expected WindowsChanged");
        assert_eq!(payload.windows.len(), 2);
        assert_eq!(payload.windows[0].id, 1);
        assert_eq!(payload.windows[0].title, "Claude Code");
        assert_eq!(payload.windows[0].app_id, "Alacritty");
        assert_eq!(payload.windows[0].workspace_id, 1);
        assert!(payload.windows[0].focused);
        assert_eq!(payload.windows[1].id, 2);
        assert!(!payload.windows[1].focused);
    }

    #[test]
    fn test_parse_unknown_event() {
        let json = r#"{"UnknownEvent":{"window":{}}}"#;
        let event: RawNiriEvent = serde_json::from_str(json).expect("expected value");
        assert!(event.keyboard_layouts_changed.is_none());
        assert!(event.keyboard_layout_switched.is_none());
        assert!(event.config_loaded.is_none());
        assert!(event.windows_changed.is_none());
    }
}
