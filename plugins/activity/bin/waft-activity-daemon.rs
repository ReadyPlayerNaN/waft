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
use waft_plugin_activity::{config, event_stream, idle, i18n, logind, project_for_pid, ActivityPlugin};

fn main() -> anyhow::Result<()> {
    waft_plugin::PluginRunner::new(
        "activity",
        &[
            waft_protocol::entity::activity::ACTIVITY_STATUS_ENTITY_TYPE,
            waft_protocol::entity::activity::PROJECT_CONFIG_ENTITY_TYPE,
        ],
    )
    .i18n(i18n(), "plugin-name", "plugin-description")
    .run(|notifier| async move { build(notifier).await })
}

/// Metadata of every known niri window. `WindowFocusChanged` carries
/// only the id, so the focused window's app/title/workspace has to come
/// from this cache; without it focus switches between already-open
/// windows would record intervals with empty app_id and title (niri does
/// NOT resend WindowOpenedOrChanged on a plain focus switch).
struct WindowCache {
    /// Project attribution is opt-in: it activates only when at least one
    /// `[[projects]]` entry exists in the main config. Without it the
    /// plugin never reads `/proc` and every row stays unassigned.
    projects_enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    windows: std::collections::HashMap<u64, CachedWindow>,
}

/// Cached window plus the owning pid: attribution reads the pid's
/// cgroup, and a window may surface before the process physically
/// lands in the scope (spawn/cgroup race) — the pid lets that resolve
/// itself at focus time instead of staying unattributed.
struct CachedWindow {
    ref_: store::WindowRef,
    pid: Option<i64>,
}

impl WindowCache {
    fn new(projects_enabled: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        Self {
            projects_enabled,
            windows: Default::default(),
        }
    }

    fn sync(&mut self, windows: &[event_stream::WindowInfo]) {
        self.windows.clear();
        for w in windows {
            self.upsert(w);
        }
    }

    fn upsert(&mut self, w: &event_stream::WindowInfo) {
        let project = if self.projects_enabled.load(std::sync::atomic::Ordering::Relaxed) {
            w.pid.and_then(project_for_pid)
        } else {
            None
        };
        self.windows.insert(
            w.id,
            CachedWindow {
                ref_: store::WindowRef {
                    id: w.id.to_string(),
                    app_id: w.app_id.clone(),
                    title: w.title.clone(),
                    workspace_id: w.workspace_id,
                    project,
                },
                pid: w.pid,
            },
        );
    }

    fn closed(&mut self, id: u64) {
        self.windows.remove(&id);
    }

    fn renamed(&mut self, id: u64, title: &str) {
        if let Some(w) = self.windows.get_mut(&id) {
            w.ref_.title = title.to_string();
        }
    }

    /// Metadata for a focused window id; `None` for unknown ids (the
    /// caller skips the event instead of recording empty metadata).
    /// Windows cached without a project re-read their cgroup here: the
    /// spawn-to-cgroup race means the upsert-time read can precede the
    /// process entering the slice, and focus is the natural boundary
    /// where the truth is available.
    fn focus(&mut self, id: u64) -> Option<store::WindowRef> {
        let enabled = self.projects_enabled.load(std::sync::atomic::Ordering::Relaxed);
        let cached = self.windows.get_mut(&id)?;
        if enabled
            && cached.ref_.project.is_none()
            && let Some(pid) = cached.pid
            && let Some(project) = project_for_pid(pid)
        {
            cached.ref_.project = Some(project);
        }
        Some(cached.ref_.clone())
    }
}

/// Resolve the focused window from the cache and feed the state
/// machine. Unknown ids are skipped: niri does not resend
/// WindowOpenedOrChanged on a plain focus switch, so fabricating empty
/// metadata here would record an interval without app/title. Shared by
/// the three niri focus paths.
fn focus_and_record(
    window_cache: &mut WindowCache,
    state: &std::sync::Arc<StdMutex<store::State>>,
    persist: &store::persist::Persist,
    notifier: &EntityNotifier,
    id: u64,
) {
    if let Some(window) = window_cache.focus(id) {
        waft_plugin_activity::process_event(
            state,
            persist,
            notifier,
            Event::FocusChanged { window },
        );
    }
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

    // Attribution opt-in flag: created BEFORE the startup focused-window
    // read so the ungated `project_for_pid` there cannot attribute a
    // project when the user has projects disabled (a stale slice can
    // still be found in a cgroup after the config was cleared).
    let projects_enabled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
        !waft_config::Config::load().projects.is_empty(),
    ));

    // Last known focused window (for idle-resume sessions).
    let focus = tokio::task::spawn_blocking(event_stream::focused_window)
        .await
        .ok()
        .flatten();
    if let Some(window) = focus {
        let project = if projects_enabled.load(std::sync::atomic::Ordering::Relaxed) {
            window.pid.and_then(project_for_pid)
        } else {
            None
        };
        state.lock_or_recover().last_focus = Some(store::WindowRef {
            project,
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
        // Clone BEFORE the async move: an in-block `idle_tx.clone()`
        // would capture the original by move and starve
        // ActivityPlugin::new below.
        let idle_tx_watch = idle_tx.clone();
        tokio::spawn(async move {
            // The opt-in flag was created before the startup focused-window
            // read (see above); the config watch keeps it live so the
            // settings editor can turn attribution on/off without a
            // daemon restart. The idle channel and persist clone feed the
            // same watch's live-config propagation.
            spawn_config_watch(
                projects_enabled.clone(),
                notifier.clone(),
                state.clone(),
                persist.clone(),
                idle_tx_watch,
            );
            let mut window_cache = WindowCache::new(projects_enabled);
            while let Ok(event) = niri_rx.recv_async().await {
                match event {
                    event_stream::NiriEvent::WindowsChanged { windows } => {
                        window_cache.sync(&windows);
                        if let Some(w) = windows.iter().find(|w| w.focused) {
                            focus_and_record(&mut window_cache, &state, &persist, &notifier, w.id);
                        }
                    }
                    event_stream::NiriEvent::WindowOpenedOrChanged { window } => {
                        window_cache.upsert(&window);
                        if window.focused {
                            focus_and_record(
                                &mut window_cache,
                                &state,
                                &persist,
                                &notifier,
                                window.id,
                            );
                        }
                    }
                    event_stream::NiriEvent::WindowFocusChanged { id } => {
                        // The event carries only the id; resolve the
                        // metadata from the cache.
                        focus_and_record(&mut window_cache, &state, &persist, &notifier, id);
                    }
                    event_stream::NiriEvent::WindowTitleChanged { id, title } => {
                        window_cache.renamed(id, &title);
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
                        window_cache.closed(id);
                        // Niri reports every close, including background windows.
                        let focused = state.lock_or_recover().last_focus.as_ref()
                            .is_some_and(|window| window.id == id.to_string());
                        if focused {
                            waft_plugin_activity::process_event(
                                &state,
                                &persist,
                                &notifier,
                                Event::FocusClosed,
                            );
                        }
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


/// Watch the waft config file for changes and keep the project-attribution
/// opt-in flag in sync (`[[projects]]` presence). Event-driven: an inotify
/// watch on the config file plus its parent directory (atomic replace
/// produces IN_MOVED_TO/IN_CREATE on the directory, not IN_MODIFY on the
/// file). Runs on its own OS thread; a watch failure disables live updates
/// but never the daemon.
/// Classify one inotify event batch: did it touch a watched config
/// file (`relevant`) and did a watch descriptor die (`ignored`,
/// requiring a rebuild)? Shared by the blocking wait and the
/// non-blocking burst drain.
fn scan_events(events: inotify::Events<'_>, file_names: &[std::ffi::OsString]) -> (bool, bool) {
    let mut relevant = false;
    let mut ignored = false;
    for event in events {
        if event.mask.contains(inotify::EventMask::IGNORED) {
            // Watch descriptor died (file moved/deleted): rebuild.
            ignored = true;
        }
        let name = event.name.as_ref();
        if name.is_none_or(|n| file_names.iter().any(|f| f == n)) {
            relevant = true;
        }
    }
    (relevant, ignored)
}

fn spawn_config_watch(
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    notifier: EntityNotifier,
    state: std::sync::Arc<StdMutex<store::State>>,
    persist: store::persist::Persist,
    idle_tx: flume::Sender<idle::IdleCommand>,
) {
    // Both config files feed this daemon: the main config carries
    // `[[projects]]`, activity.toml carries threshold/retention/titles/
    // work-apps. Either changing triggers the same apply.
    let main_path = waft_config::Config::config_path();
    let activity_path = config::config_path();
    if main_path.is_none() && activity_path.is_none() {
        warn!("[activity] no config paths; live config sync disabled");
        return;
    };
    let paths: Vec<std::path::PathBuf> = main_path
        .iter()
        .chain(activity_path.iter())
        .cloned()
        .collect();
    let parents: Vec<std::path::PathBuf> = paths
        .iter()
        .map(|p| {
            p.parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| std::path::PathBuf::from("."))
        })
        .collect();
    let file_names: Vec<std::ffi::OsString> = paths
        .iter()
        .map(|p| p.file_name().map(std::ffi::OsStr::to_owned).unwrap_or_default())
        .collect();
    std::thread::Builder::new()
        .name("activity-config-watch".into())
        .spawn(move || {
            use inotify::{Inotify, WatchMask};
            use std::sync::atomic::Ordering;
            loop {
                let mut ino = match Inotify::init() {
                    Ok(ino) => ino,
                    Err(e) => {
                        warn!("[activity] config watch init failed: {e} (retrying in 30s)");
                        std::thread::sleep(std::time::Duration::from_secs(30));
                        continue;
                    }
                };
                let mut any_file_ok = false;
                for p in &paths {
                    if ino
                        .watches()
                        .add(p, WatchMask::MODIFY | WatchMask::MOVE_SELF | WatchMask::DELETE_SELF)
                        .is_ok()
                    {
                        any_file_ok = true;
                    }
                }
                let mut any_dir_ok = false;
                for d in &parents {
                    if ino
                        .watches()
                        .add(d, WatchMask::MOVED_TO | WatchMask::CREATE | WatchMask::CLOSE_WRITE)
                        .is_ok()
                    {
                        any_dir_ok = true;
                    }
                }
                if !any_file_ok && !any_dir_ok {
                    warn!(
                        "[activity] config watch on {paths:?} failed: all watches unusable (retrying in 30s)"
                    );
                    drop(ino);
                    std::thread::sleep(std::time::Duration::from_secs(30));
                    continue;
                }
                // Rebuild the closure each iteration: clone the captures
                // (move closure inside `loop` would consume them).
                let flag = flag.clone();
                let notifier = notifier.clone();
                let state = state.clone();
                let persist = persist.clone();
                let idle_tx = idle_tx.clone();
                let apply = move |reason: &str| {
                    let cfg = config::load();
                    let projects = waft_config::Config::load();
                    let enabled = !projects.projects.is_empty();
                    let previous = flag.swap(enabled, Ordering::Relaxed);
                    if previous != enabled {
                        info!(
                            "[activity] config {reason}: project attribution {}",
                            if enabled { "enabled" } else { "disabled" }
                        );
                    }

                    // Propagate the other watched fields live, mirroring
                    // what the action handlers do on direct edits:
                    // threshold re-arms the wayland idle timer, retention
                    // prunes immediately, disabling titles clears the mirror.
                    let clear_title;
                    {
                        let mut st = state.lock_or_recover();
                        if st.idle_threshold_s != cfg.idle_threshold_s {
                            info!(
                                "[activity] config {reason}: idle threshold {}s -> {}s",
                                st.idle_threshold_s, cfg.idle_threshold_s
                            );
                            st.idle_threshold_s = cfg.idle_threshold_s;
                            let _ =
                                idle_tx.send(idle::IdleCommand::SetThreshold(cfg.idle_threshold_s));
                        }
                        clear_title = st.log_titles && !cfg.log_titles;
                        st.log_titles = cfg.log_titles;
                        if st.work_apps != cfg.work_apps {
                            st.work_apps = cfg.work_apps.clone();
                        }
                        if st.retention_days != cfg.retention_days {
                            let old_days = st.retention_days;
                            st.retention_days = cfg.retention_days;
                            drop(st);
                            let now_ms = chrono::Utc::now().timestamp_millis();
                            let removed = persist.prune(cfg.retention_days, now_ms);
                            info!(
                                "[activity] config {reason}: retention {old_days}d -> {}d, pruned {removed} rows",
                                cfg.retention_days
                            );
                        }
                    }

                    if clear_title {
                        persist.sync_current();
                    }

                    // Project list entity may have changed even when no
                    // tracked field did (e.g. names only) — always notify;
                    // subscribers dedup identical payloads.
                    notifier.notify();
                };
                // Re-read once right away (covers changes between startup and watch).
                apply("changed");
                let mut buffer = [0u8; 4096];
                loop {
                    // `Inotify::new()` backs the fd with NON-blocking I/O:
                    // a bare `read_events` loop spins on EAGAIN and burns a
                    // core. Wait on the next event boundary with the
                    // crate's blocking read, then drain the rest of the
                    // burst non-blocking and apply ONCE: a single settings
                    // save produces several events and each would
                    // otherwise trigger a redundant notify() and duplicate
                    // entity pushes.
                    let mut relevant = false;
                    let mut ignored = false;
                    match ino.read_events_blocking(&mut buffer) {
                        Ok(events) => {
                            let (r, i) = scan_events(events, &file_names);
                            relevant |= r;
                            ignored |= i;
                        }
                        Err(e) => {
                            warn!("[activity] config watch read failed: {e} (rebuilding)");
                            ignored = true;
                        }
                    }
                    loop {
                        match ino.read_events(&mut buffer) {
                            Ok(events) => {
                                // `Events` is a lazy iterator over the queued
                                // events; running dry yields WouldBlock next.
                                let (r, i) = scan_events(events, &file_names);
                                relevant |= r;
                                ignored |= i;
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(e) => {
                                warn!("[activity] config watch read failed: {e} (rebuilding)");
                                ignored = true;
                                break;
                            }
                        }
                    }
                    if relevant {
                        apply("changed");
                    }
                    if ignored {
                        break;
                    }
                }
                drop(ino);
            }
        })
        .map(|_| ())
        .unwrap_or_else(|e| warn!("[activity] cannot spawn config watch thread: {e}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64, app: &str, title: &str, focused: bool) -> event_stream::WindowInfo {
        event_stream::WindowInfo {
            id,
            title: title.to_string(),
            app_id: app.to_string(),
            workspace_id: Some(1),
            pid: None,
            focused,
        }
    }

    #[test]
    fn cache_resolves_project_from_window_pid() {
        let mut cache = WindowCache::new(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)));
        // This test process is not inside a project slice, so the
        // attribution must stay empty; the pid plumbing itself is
        // exercised (no panic, no fabricated project).
        let mut w = window(5, "code", "Readme", true);
        w.pid = Some(std::process::id() as i64);
        cache.upsert(&w);
        let focus = cache.focus(5).expect("cached");
        assert_eq!(focus.project, None);
    }

    #[test]
    fn project_attribution_is_opt_in() {
        // Feature off (no [[projects]] configured): pid is present, but
        // no /proc read happens and the window stays unassigned.
        let mut cache = WindowCache::new(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let mut w = window(6, "code", "Readme", true);
        w.pid = Some(std::process::id() as i64);
        cache.upsert(&w);
        assert_eq!(cache.focus(6).expect("cached").project, None);
    }

    #[test]
    fn focus_resolves_metadata_from_cache() {
        let mut cache = WindowCache::new(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        cache.sync(&[window(1, "Alacritty", "vim", true), window(2, "firefox", "FF", false)]);

        // Plain focus switch: only the id arrives, the cache supplies the
        // metadata that used to be recorded as empty strings.
        let resolved = cache.focus(2).expect("known id");
        assert_eq!(resolved.app_id, "firefox");
        assert_eq!(resolved.title, "FF");
        assert_eq!(resolved.workspace_id, Some(1));

        assert!(cache.focus(99).is_none(), "unknown ids are skipped");
    }

    #[test]
    fn upsert_rename_close_maintain_the_cache() {
        let mut cache = WindowCache::new(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        cache.upsert(&window(5, "app", "old", false));
        cache.renamed(5, "new");
        assert_eq!(cache.focus(5).expect("alive").title, "new");

        cache.closed(5);
        assert!(cache.focus(5).is_none(), "closed windows leave the cache");
    }

    #[test]
    fn sync_replaces_the_snapshot() {
        let mut cache = WindowCache::new(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        cache.upsert(&window(9, "stale", "stale", false));
        cache.sync(&[window(1, "a", "t", false)]);
        assert!(cache.focus(9).is_none(), "windows gone from the snapshot drop out");
        assert_eq!(cache.focus(1).expect("fresh").app_id, "a");
    }
}

