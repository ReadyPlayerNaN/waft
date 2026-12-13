//! Activity daemon -- binary entrypoint.
//!
//! Wires the monitoring sources (niri event stream, Wayland idle protocol,
//! logind) into the state machine and the SQLite log. All sources are
//! event-driven; the only periodic task is the 30s `current` row flush that
//! bounds crash loss of the open interval.

use std::sync::{Arc, Mutex as StdMutex};

use log::{info, warn};
use waft_plugin::{EntityNotifier, StateLocker};
use waft_plugin_activity::store::{self, Event, Phase, State};
use waft_plugin_activity::{config, event_stream, idle, i18n, logind, ActivityPlugin};

fn main() -> anyhow::Result<()> {
    waft_plugin::PluginRunner::new(
        "activity",
        &[waft_protocol::entity::activity::ACTIVITY_STATUS_ENTITY_TYPE],
    )
    .i18n(i18n(), "plugin-name", "plugin-description")
    .run(|notifier| async move { build(notifier).await })
}

async fn build(notifier: EntityNotifier) -> anyhow::Result<ActivityPlugin> {
    let cfg = config::load();
    let state = Arc::new(StdMutex::new({
        let mut s = State::new(
            cfg.enabled,
            cfg.log_titles,
            cfg.idle_threshold_s,
            cfg.retention_days,
        );
        s.work_apps = cfg.work_apps.clone();
        s
    }));

    let persist = store::persist::Persist::open(state.clone());
    let now_ms = chrono::Utc::now().timestamp_millis();
    persist.recover(now_ms);
    persist.prune(cfg.retention_days, now_ms);

    // Last known focused window (for idle-resume sessions).
    let focus = tokio::task::spawn_blocking(event_stream::focused_window)
        .await
        .ok()
        .flatten();
    if let Some(window) = focus {
        state.lock_or_recover().last_focus = Some(store::WindowRef {
            id: window.id.to_string(),
            app_id: window.app_id,
            title: window.title,
            workspace_id: window.workspace_id,
        });
    }

    // Wayland idle monitor (own thread, own connection).
    let (idle_tx, idle_rx) = idle::spawn_idle_monitor(cfg.idle_threshold_s);

    // Logind monitor (system bus).
    let logind_conn = zbus::Connection::system().await.ok();
    let mut logind_rx = None;
    if let Some(ref conn) = logind_conn {
        match logind::spawn_logind_monitor(conn).await {
            Ok((hints, rx)) => {
                logind_rx = Some(rx);
                let mut guard = state.lock_or_recover();
                if hints.locked {
                    guard.phase = Phase::Locked;
                } else if hints.idle {
                    guard.phase = Phase::Idle;
                }
                info!(
                    "[activity] initial hints: idle={} locked={}",
                    hints.idle, hints.locked
                );
            }
            Err(e) => warn!("[activity] logind monitor unavailable: {e}"),
        }
    } else {
        warn!("[activity] system bus unavailable, lock boundaries not tracked");
    }

    // Niri event stream -> state machine.
    let niri_rx = event_stream::spawn_event_stream();
    {
        let state = state.clone();
        let persist = persist.clone();
        let notifier = notifier.clone();
        tokio::spawn(async move {
            while let Ok(event) = niri_rx.recv_async().await {
                match event {
                    event_stream::NiriEvent::WindowsChanged { windows } => {
                        let focused = windows.iter().find(|w| w.focused);
                        if let Some(w) = focused {
                            waft_plugin_activity::process_event(
                                &state,
                                &persist,
                                &notifier,
                                Event::FocusChanged {
                                    window: store::WindowRef {
                                        id: w.id.to_string(),
                                        app_id: w.app_id.clone(),
                                        title: w.title.clone(),
                                        workspace_id: w.workspace_id,
                                    },
                                },
                            );
                        }
                    }
                    event_stream::NiriEvent::WindowOpenedOrChanged { window } => {
                        if window.focused {
                            waft_plugin_activity::process_event(
                                &state,
                                &persist,
                                &notifier,
                                Event::FocusChanged {
                                    window: store::WindowRef {
                                        id: window.id.to_string(),
                                        app_id: window.app_id.clone(),
                                        title: window.title.clone(),
                                        workspace_id: window.workspace_id,
                                    },
                                },
                            );
                        }
                    }
                    event_stream::NiriEvent::WindowFocusChanged { id } => {
                        // The event carries only the id; the focused window's
                        // metadata gets corrected by the title/opened events
                        // niri sends alongside focus changes.
                        waft_plugin_activity::process_event(
                            &state,
                            &persist,
                            &notifier,
                            Event::FocusChanged {
                                window: store::WindowRef {
                                    id: id.to_string(),
                                    app_id: String::new(),
                                    title: String::new(),
                                    workspace_id: None,
                                },
                            },
                        );
                    }
                    event_stream::NiriEvent::WindowTitleChanged { id, title } => {
                        waft_plugin_activity::process_event(
                            &state,
                            &persist,
                            &notifier,
                            Event::TitleChanged {
                                window_id: id.to_string(),
                                title,
                            },
                        );
                    }
                    event_stream::NiriEvent::WindowClosed { id } => {
                        waft_plugin_activity::process_event(
                            &state,
                            &persist,
                            &notifier,
                            Event::FocusClosed,
                        );
                        let _ = id;
                    }
                }
            }
            warn!("[activity] niri event channel closed");
        });
    }

    // Idle transitions -> state machine.
    {
        let state = state.clone();
        let persist = persist.clone();
        let notifier = notifier.clone();
        tokio::spawn(async move {
            while let Ok(event) = idle_rx.recv_async().await {
                let event = match event {
                    idle::IdleEvent::Idled => Event::Idled,
                    idle::IdleEvent::Resumed => Event::Resumed,
                };
                waft_plugin_activity::process_event(&state, &persist, &notifier, event);
            }
        });
    }

    // Logind transitions -> state machine.
    if let Some(rx) = logind_rx {
        let state = state.clone();
        let persist = persist.clone();
        let notifier = notifier.clone();
        tokio::spawn(async move {
            while let Ok(event) = rx.recv_async().await {
                let event = match event {
                    logind::LogindEvent::Locked => Event::Locked,
                    logind::LogindEvent::Unlocked => Event::Unlocked,
                    logind::LogindEvent::Sleep => Event::Sleep,
                    logind::LogindEvent::Wake => Event::Wake,
                };
                waft_plugin_activity::process_event(&state, &persist, &notifier, event);
            }
        });
    }

    // Periodic flush of the open interval (crash recovery) + status refresh
    // so today_active_seconds stays current without events.
    {
        let persist = persist.clone();
        let notifier = notifier.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(30));
            loop {
                ticker.tick().await;
                persist.sync_current();
                notifier.notify();
            }
        });
    }

    // Keep the idle command channel alive for the plugin's runtime changes.
    let plugin = ActivityPlugin::new(
        state,
        persist,
        Some(idle_tx),
        logind_conn,
        notifier,
    );

    Ok(plugin)
}
