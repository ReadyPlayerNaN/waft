//! awww plugin composition: config, state, wallpaper applicator, darkman
//! signal monitoring, and day-segment scheduling.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{Local, Timelike};
use serde::Deserialize;
use waft_plugin::StateLocker;
use waft_plugin::dbus_monitor::{SignalMonitorConfig, monitor_signal};
use waft_plugin::*;
use zbus::Connection;

use waft_protocol::entity::display::{
    DaySegment, WALLPAPER_MANAGER_ENTITY_TYPE, WallpaperManager, WallpaperMode, WallpaperTransition,
};

static I18N: LazyLock<waft_i18n::I18n> = LazyLock::new(|| {
    waft_i18n::I18n::new(&[
        ("en-US", include_str!("../locales/en-US/awww.ftl")),
        ("cs-CZ", include_str!("../locales/cs-CZ/awww.ftl")),
    ])
});

fn i18n() -> &'static waft_i18n::I18n {
    &I18N
}

const DARKMAN_DESTINATION: &str = "nl.whynothugo.darkman";
const DARKMAN_PATH: &str = "/nl/whynothugo/darkman";
const DARKMAN_INTERFACE: &str = "nl.whynothugo.darkman";

/// Plugin configuration persisted to config.toml.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct AwwwConfig {
    #[allow(dead_code)]
    id: String,
    wallpaper_dir: String,
    sync: bool,
    transition: TransitionConfig,
    mode: String,
}

impl Default for AwwwConfig {
    fn default() -> Self {
        Self {
            id: "awww".to_string(),
            wallpaper_dir: "~/.config/waft/wallpapers".to_string(),
            sync: true,
            transition: TransitionConfig::default(),
            mode: "static".to_string(),
        }
    }
}

/// Transition configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct TransitionConfig {
    transition_type: String,
    fps: u32,
    angle: u32,
    duration: f64,
}

impl Default for TransitionConfig {
    fn default() -> Self {
        Self {
            transition_type: "fade".to_string(),
            fps: 60,
            angle: 0,
            duration: 1.0,
        }
    }
}

/// Commands sent to the wallpaper applicator task.
enum WallpaperCommand {
    /// Apply a random wallpaper from the given directory.
    ApplyFromDir { dir: String },
}

/// Shared plugin state.
struct AwwwState {
    /// The CLI backend in use ("awww" or "swww").
    backend: String,
    /// Per-output current wallpaper paths (from query).
    outputs: HashMap<String, Option<String>>,
    /// Active transition config.
    transition: TransitionConfig,
    /// Wallpaper directory (unexpanded, as stored in config).
    wallpaper_dir: String,
    /// Sync mode.
    sync: bool,
    /// Whether the backend binary is available.
    available: bool,
    /// Whether the backend daemon is currently active.
    active: bool,
    /// Active wallpaper mode.
    mode: WallpaperMode,
    /// Current day segment (tracked even when not in DayTracking mode).
    current_segment: Option<DaySegment>,
    /// Whether style tracking mode is available (darkman D-Bus reachable).
    style_tracking_available: bool,
    /// Current dark mode state from darkman (None = unknown).
    dark_mode_active: Option<bool>,
}

fn lock_state(state: &StdMutex<AwwwState>) -> std::sync::MutexGuard<'_, AwwwState> {
    state.lock_or_recover()
}

/// Detect which wallpaper CLI backend is available. Prefers `awww`, falls back to `swww`.
fn detect_backend() -> String {
    for candidate in ["awww", "swww"] {
        if backend_binary_available(candidate) {
            return candidate.to_string();
        }
    }
    "awww".to_string()
}

fn backend_binary_available(backend: &str) -> bool {
    std::process::Command::new(backend)
        .arg("--version")
        .output()
        .is_ok()
}

fn backend_daemon_binary(backend: &str) -> &'static str {
    match backend {
        "swww" => "swww-daemon",
        _ => "awww-daemon",
    }
}

fn backend_stop_args(backend: &str) -> Vec<&'static str> {
    match backend {
        "swww" => vec!["kill"],
        _ => vec!["kill"],
    }
}

/// Parse a mode string into WallpaperMode.
fn parse_mode(s: &str) -> WallpaperMode {
    match s {
        "style-tracking" => WallpaperMode::StyleTracking,
        "day-tracking" => WallpaperMode::DayTracking,
        _ => WallpaperMode::Static,
    }
}

/// Serialize WallpaperMode to config string.
fn mode_to_str(mode: WallpaperMode) -> &'static str {
    match mode {
        WallpaperMode::Static => "static",
        WallpaperMode::StyleTracking => "style-tracking",
        WallpaperMode::DayTracking => "day-tracking",
    }
}

/// The awww plugin.
struct AwwwPlugin {
    state: Arc<StdMutex<AwwwState>>,
    wp_tx: tokio::sync::mpsc::Sender<WallpaperCommand>,
}

impl AwwwPlugin {
    async fn new(wp_tx: tokio::sync::mpsc::Sender<WallpaperCommand>) -> Result<Self> {
        // Load config: try "awww" first (new), fall back to "swww" (migration).
        let config: AwwwConfig = waft_plugin::config::load_plugin_config("awww")
            .or_else(|_| waft_plugin::config::load_plugin_config("swww"))
            .unwrap_or_default();

        let mode = parse_mode(&config.mode);
        let backend = detect_backend();
        let available = backend_binary_available(&backend);

        // Query current state; this is the active-state oracle.
        let (active, outputs) = match run_query(&backend).await {
            Ok(outputs) => (true, outputs),
            Err(e) => {
                log::warn!("[awww] {backend} query failed, marking inactive: {e}");
                (false, HashMap::new())
            }
        };

        // Compute initial day segment
        let now = Local::now();
        let current_segment = Some(DaySegment::from_time(now.hour(), now.minute()));

        log::info!(
            "[awww] Plugin started: backend={backend}, available={available}, active={active}, outputs={}, mode={:?}",
            outputs.len(),
            mode,
        );

        Ok(Self {
            state: Arc::new(StdMutex::new(AwwwState {
                backend,
                outputs,
                transition: config.transition,
                wallpaper_dir: config.wallpaper_dir,
                sync: config.sync,
                available,
                active,
                mode,
                current_segment,
                style_tracking_available: false,
                dark_mode_active: None,
            })),
            wp_tx,
        })
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, AwwwState> {
        lock_state(&self.state)
    }

    /// Build a WallpaperTransition from the current config.
    fn transition_from_config(config: &TransitionConfig) -> WallpaperTransition {
        WallpaperTransition {
            transition_type: config.transition_type.clone(),
            fps: config.fps,
            angle: config.angle,
            duration: config.duration,
        }
    }

    /// Expand `~` prefix in a path to the user's home directory.
    fn expand_tilde(path: &str) -> String {
        if let Some(rest) = path.strip_prefix("~/")
            && let Some(home) = dirs::home_dir()
        {
            return home.join(rest).to_string_lossy().to_string();
        } else if path == "~"
            && let Some(home) = dirs::home_dir()
        {
            return home.to_string_lossy().to_string();
        }
        path.to_string()
    }

    /// Refresh outputs by re-running query.
    async fn refresh_state(&self) {
        let (backend, available) = {
            let state = self.lock_state();
            (state.backend.clone(), state.available)
        };
        if !available {
            let mut state = self.lock_state();
            state.active = false;
            state.outputs.clear();
            return;
        }

        match run_query(&backend).await {
            Ok(outputs) => {
                let mut state = self.lock_state();
                state.outputs = outputs;
                state.active = true;
            }
            Err(e) => {
                log::warn!("[awww] refresh query failed: {e}");
                let mut state = self.lock_state();
                state.active = false;
                state.outputs.clear();
            }
        }
    }

    /// Compute the active wallpaper directory based on mode.
    fn active_wallpaper_dir(state: &AwwwState) -> String {
        let base = Self::expand_tilde(&state.wallpaper_dir);
        match state.mode {
            WallpaperMode::Static => base,
            WallpaperMode::StyleTracking => {
                let subfolder = match state.dark_mode_active {
                    Some(true) => "dark",
                    _ => "light",
                };
                format!("{base}/{subfolder}")
            }
            WallpaperMode::DayTracking => {
                let segment = state.current_segment.unwrap_or_else(|| {
                    let now = Local::now();
                    DaySegment::from_time(now.hour(), now.minute())
                });
                format!("{}/{}", base, segment.folder_name())
            }
        }
    }

    /// Persist the current config to config.toml.
    fn persist_config(&self) {
        let state = self.lock_state();
        let config_path = match dirs::config_dir() {
            Some(d) => d.join("waft/config.toml"),
            None => {
                log::warn!("[awww] cannot determine config directory for persistence");
                return;
            }
        };

        if let Err(e) = persist_awww_config(
            &config_path,
            &state.wallpaper_dir,
            state.sync,
            &state.transition,
            state.mode,
        ) {
            log::error!("[awww] failed to persist config: {e}");
        }
    }
}

#[async_trait::async_trait]
impl Plugin for AwwwPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        let state = self.lock_state();
        let transition = Self::transition_from_config(&state.transition);

        let mut entities = Vec::new();

        // Per-output entities
        for (output, wallpaper) in &state.outputs {
            let manager = WallpaperManager {
                output: output.clone(),
                current_wallpaper: wallpaper.clone(),
                available: state.available,
                active: state.active,
                transition: transition.clone(),
                wallpaper_dir: state.wallpaper_dir.clone(),
                sync: state.sync,
                mode: state.mode,
                current_segment: state.current_segment,
                style_tracking_available: state.style_tracking_available,
            };
            entities.push(Entity::new(
                Urn::new("awww", WALLPAPER_MANAGER_ENTITY_TYPE, output),
                WALLPAPER_MANAGER_ENTITY_TYPE,
                &manager,
            ));
        }

        // Synthetic "all" entity
        let all_wallpaper = if state.sync {
            state.outputs.values().next().cloned().flatten()
        } else {
            None
        };

        let all_manager = WallpaperManager {
            output: "all".to_string(),
            current_wallpaper: all_wallpaper,
            available: state.available,
            active: state.active,
            transition: transition.clone(),
            wallpaper_dir: state.wallpaper_dir.clone(),
            sync: state.sync,
            mode: state.mode,
            current_segment: state.current_segment,
            style_tracking_available: state.style_tracking_available,
        };
        entities.push(Entity::new(
            Urn::new("awww", WALLPAPER_MANAGER_ENTITY_TYPE, "all"),
            WALLPAPER_MANAGER_ENTITY_TYPE,
            &all_manager,
        ));

        entities
    }

    async fn handle_action(
        &self,
        urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        let output_id = urn.id().to_string();

        match action.as_str() {
            "start" => {
                let backend = self.lock_state().backend.clone();
                // Optimistic flip BEFORE the slow spawn: any notifier-driven
                // publish during the window must not resurrect the old
                // active=true entity (the toggle would blink back on).
                {
                    let mut state = self.lock_state();
                    state.active = true;
                    state.outputs.clear();
                }
                match start_backend_daemon(&backend).await {
                    Ok(outputs) => {
                        let mut state = self.lock_state();
                        state.outputs = outputs;
                    }
                    Err(e) => {
                        // daemon did not start — revert so the entity never
                        // reports a backend that is not running
                        let mut state = self.lock_state();
                        state.active = false;
                        return Err(e);
                    }
                }
            }

            "stop" => {
                let backend = self.lock_state().backend.clone();
                // Optimistic flip BEFORE the kill: the kill + exit-grace wait
                // runs for seconds, and a publish in that window must carry
                // the off-state, not the stale one. Revert only if the daemon
                // provably outlived the kill attempt.
                {
                    let mut state = self.lock_state();
                    state.active = false;
                    state.outputs.clear();
                }
                if let Err(e) = stop_backend_daemon(&backend).await {
                    self.refresh_state().await;
                    return Err(e);
                }
            }

            "set-wallpaper" => {
                let path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("missing 'path' parameter"))?;

                let (backend, transition, sync, targets): (
                    String,
                    TransitionConfig,
                    bool,
                    Option<String>,
                ) = {
                    let state = self.lock_state();
                    let targets = if sync_applies(&output_id, state.sync) {
                        None
                    } else {
                        Some(output_id.clone())
                    };
                    (
                        state.backend.clone(),
                        state.transition.clone(),
                        state.sync,
                        targets,
                    )
                };

                run_img(&backend, path, targets.as_deref(), &transition).await?;

                if sync {
                    log::debug!("[awww] set-wallpaper in sync mode, applied to all outputs");
                }

                self.refresh_state().await;
            }

            "random" => {
                let (backend, dir, transition, sync) = {
                    let state = self.lock_state();
                    (
                        state.backend.clone(),
                        Self::active_wallpaper_dir(&state),
                        state.transition.clone(),
                        state.sync,
                    )
                };

                let path = pick_random_wallpaper(&dir)?;
                let path_str = path.to_string_lossy();

                let targets = if sync_applies(&output_id, sync) {
                    None
                } else {
                    Some(output_id.as_str())
                };

                run_img(&backend, &path_str, targets, &transition).await?;
                self.refresh_state().await;
            }

            "set-mode" => {
                let mode_str = params
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("missing 'mode' parameter"))?;
                let new_mode = match mode_str {
                    "static" => WallpaperMode::Static,
                    "style-tracking" => WallpaperMode::StyleTracking,
                    "day-tracking" => WallpaperMode::DayTracking,
                    _ => anyhow::bail!("unknown mode: {mode_str}"),
                };

                {
                    let mut s = self.lock_state();
                    if new_mode == WallpaperMode::StyleTracking && !s.style_tracking_available {
                        anyhow::bail!("style-tracking unavailable: darkman not running");
                    }
                    s.mode = new_mode;
                }

                // Apply wallpaper for the new mode immediately
                match new_mode {
                    WallpaperMode::Static => { /* no auto-change */ }
                    WallpaperMode::StyleTracking => {
                        let dir = {
                            let state = self.lock_state();
                            if state.dark_mode_active.is_some() {
                                Some(Self::active_wallpaper_dir(&state))
                            } else {
                                None
                            }
                        };
                        if let Some(dir) = dir
                            && let Err(e) =
                                self.wp_tx.try_send(WallpaperCommand::ApplyFromDir { dir })
                        {
                            log::warn!("[awww] failed to queue style-tracking wallpaper: {e}");
                        }
                    }
                    WallpaperMode::DayTracking => {
                        let dir = {
                            let state = self.lock_state();
                            Self::active_wallpaper_dir(&state)
                        };
                        if let Err(e) = self.wp_tx.try_send(WallpaperCommand::ApplyFromDir { dir })
                        {
                            log::warn!("[awww] failed to queue day-tracking wallpaper: {e}");
                        }
                    }
                }

                self.persist_config();
            }

            "update-transition" => {
                {
                    let mut state = self.lock_state();
                    if let Some(t) = params.get("transition_type").and_then(|v| v.as_str()) {
                        state.transition.transition_type = t.to_string();
                    }
                    if let Some(fps) = params
                        .get("fps")
                        .and_then(waft_plugin::serde_json::Value::as_u64)
                    {
                        state.transition.fps = fps as u32;
                    }
                    if let Some(angle) = params
                        .get("angle")
                        .and_then(waft_plugin::serde_json::Value::as_u64)
                    {
                        state.transition.angle = angle as u32;
                    }
                    if let Some(duration) = params
                        .get("duration")
                        .and_then(waft_plugin::serde_json::Value::as_f64)
                    {
                        state.transition.duration = duration;
                    }
                }
                self.persist_config();
            }

            "update-config" => {
                {
                    let mut state = self.lock_state();
                    if let Some(dir) = params.get("wallpaper_dir").and_then(|v| v.as_str()) {
                        state.wallpaper_dir = dir.to_string();
                    }
                    if let Some(sync) = params
                        .get("sync")
                        .and_then(waft_plugin::serde_json::Value::as_bool)
                    {
                        state.sync = sync;
                    }
                }
                self.persist_config();
            }

            other => {
                log::debug!("[awww] Unknown action: {other}");
            }
        }

        Ok(serde_json::Value::Null)
    }

    fn can_stop(&self) -> bool {
        true
    }
}

/// Whether actions should apply to all outputs (no --outputs flag).
fn sync_applies(output_id: &str, sync: bool) -> bool {
    output_id == "all" || sync
}

async fn verify_backend_state(
    backend: &str,
    want_active: bool,
) -> Result<HashMap<String, Option<String>>> {
    // 30 x 100 ms: daemon exit/ready can exceed 1 s right after login
    // under process-spawn load; bailing early used to leave the entity
    // stuck on the pre-action state until the next segment boundary.
    for _ in 0..30 {
        match run_query(backend).await {
            Ok(outputs) if want_active => return Ok(outputs),
            Err(_) if !want_active => return Ok(HashMap::new()),
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }

    if want_active {
        anyhow::bail!("{backend} daemon did not become ready in time")
    } else {
        anyhow::bail!("{backend} daemon did not stop in time")
    }
}

/// Re-query the backend and fold the result into state, then publish.
/// `expect_up` only shapes the bounded wait: right after the socket
/// appears the daemon may still be binding (retry ~2 s); after it
/// disappears one failing query is enough.
async fn reconcile_oracle(
    state: &Arc<StdMutex<AwwwState>>,
    notifier: &EntityNotifier,
    backend: &str,
    expect_up: bool,
) {
    if expect_up {
        if let Ok(outputs) = verify_backend_state(backend, true).await {
            let mut s = lock_state(state);
            s.available = true;
            s.active = true;
            s.outputs = outputs;
        } else {
            // socket existed but the daemon never answered — report down
            let mut s = lock_state(state);
            s.active = false;
            s.outputs.clear();
        }
    } else if verify_backend_state(backend, false).await.is_ok() {
        let mut s = lock_state(state);
        s.active = false;
        s.outputs.clear();
    }
    // else: the delete event raced with an immediately restarted daemon
    // and queries still succeed — keep the current (up) state.
    notifier.notify();
}

/// Event-driven daemon lifecycle watch: inotify on the backend socket
/// path reconciles the active-state oracle whenever the socket appears
/// or disappears. Covers the login race (plugin query runs before the
/// daemon binds), mid-session daemon exits, and externally spawned
/// daemons — without polling.
async fn socket_watch_task(
    state: Arc<StdMutex<AwwwState>>,
    notifier: EntityNotifier,
) -> Result<()> {
    let backend = lock_state(&state).backend.clone();
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("XDG_RUNTIME_DIR not set; socket watch disabled"))?;
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-1".to_string());
    let display_name = Path::new(&display)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&display)
        .to_string();
    // Verified against the awww client's own socket path:
    // $XDG_RUNTIME_DIR/{wayland display}-{daemon binary}.sock
    let socket_name = format!("{display_name}-{}.sock", backend_daemon_binary(&backend));
    let socket_path = runtime_dir.join(&socket_name);

    let (tx, rx) = flume::unbounded::<bool>();
    let socket_name_os = std::ffi::OsString::from(socket_name);
    let watch_dir = runtime_dir.clone();
    let socket_path_for_thread = socket_path.clone();
    // Blocking inotify reads belong on an OS thread (async-runtime
    // bridge); the async side only receives classified transitions.
    std::thread::spawn(move || {
        loop {
            let Ok(mut ino) = inotify::Inotify::init() else {
                log::error!("[awww] socket watch: inotify init failed");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            };
            if let Err(e) = ino.watches().add(
                &watch_dir,
                inotify::WatchMask::CREATE
                    | inotify::WatchMask::DELETE
                    | inotify::WatchMask::MOVED_TO
                    | inotify::WatchMask::MOVED_FROM,
            ) {
                log::error!("[awww] socket watch: cannot watch {watch_dir:?}: {e}");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            // The socket may already exist (watch installed after the
            // daemon started) or be gone (daemon exited before install).
            let _ = tx.send(socket_path_for_thread.exists());
            let mut buffer = [0u8; 64 * 1024];
            let mut rebuild = false;
            while !rebuild {
                match ino.read_events_blocking(&mut buffer) {
                    Ok(events) => {
                        for event in events {
                            if event.mask.contains(inotify::EventMask::IGNORED) {
                                rebuild = true;
                                continue;
                            }
                            if event.mask.contains(inotify::EventMask::Q_OVERFLOW) {
                                // kernel dropped events (busy runtime dir,
                                // e.g. a GUI restart burst) — recheck truth
                                let _ = tx.send(socket_path_for_thread.exists());
                                continue;
                            }
                            if event.name.as_ref().is_some_and(|n| *n == socket_name_os) {
                                let appeared = event.mask.intersects(
                                    inotify::EventMask::CREATE | inotify::EventMask::MOVED_TO,
                                );
                                let removed = event.mask.intersects(
                                    inotify::EventMask::DELETE | inotify::EventMask::MOVED_FROM,
                                );
                                if appeared != removed {
                                    let _ = tx.send(appeared);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("[awww] socket watch read failed: {e} (rebuilding)");
                        rebuild = true;
                    }
                }
            }
        }
    });

    while let Ok(appeared) = rx.recv_async().await {
        reconcile_oracle(&state, &notifier, &backend, appeared).await;
    }
    anyhow::bail!("socket event channel closed")
}

async fn start_backend_daemon(backend: &str) -> Result<HashMap<String, Option<String>>> {
    if run_query(backend).await.is_ok() {
        // Re-verify instead of trusting the first hit: a start racing a
        // daemon that is still exiting answers the query, returns success
        // without spawning, and the daemon dies right after — leaving the
        // entity up while nothing runs. verify re-queries; a dying daemon
        // fails within the deadline and the action errors out.
        return verify_backend_state(backend, true).await;
    }

    let daemon_bin = backend_daemon_binary(backend);
    tokio::process::Command::new(daemon_bin)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("failed to spawn {daemon_bin}"))?;

    verify_backend_state(backend, true).await
}

async fn stop_backend_daemon(backend: &str) -> Result<()> {
    if run_query(backend).await.is_err() {
        return Ok(());
    }

    let args = backend_stop_args(backend);
    let output = tokio::process::Command::new(backend)
        .args(&args)
        .output()
        .await
        .with_context(|| format!("failed to run {backend} {args:?}"))?;

    if !output.status.success() && run_query(backend).await.is_ok() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("{backend} kill failed: {stderr}");
    }

    let _ = verify_backend_state(backend, false).await?;
    Ok(())
}

/// Run `<backend> query` and parse the output into a map of output -> wallpaper path.
async fn run_query(backend: &str) -> Result<HashMap<String, Option<String>>> {
    let output = tokio::process::Command::new(backend)
        .arg("query")
        .output()
        .await
        .with_context(|| format!("failed to run {backend} query"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("{backend} query failed: {stderr}");
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_query_outputs(&stdout))
}

/// Parse `<backend> query` stdout into per-output wallpaper state.
///
/// Line format: `[namespace ': ']OUTPUT_NAME: WxH, scale: N, currently
/// displaying: image: /path`. The namespace-aware awww fork prefixes
/// output lines with an empty namespace segment (`: DP-1: 5120x1440, …`),
/// so empty leading fields are skipped and the output name is the first
/// non-empty field. Lines without any non-empty field (e.g. the bare
/// version line) are skipped.
fn parse_query_outputs(stdout: &str) -> HashMap<String, Option<String>> {
    let mut outputs = HashMap::new();

    for line in stdout.lines() {
        let mut remainder = line;
        let mut output_name = String::new();
        while let Some((field, rest)) = remainder.split_once(':') {
            let field = field.trim();
            remainder = rest;
            if !field.is_empty() {
                output_name = field.to_string();
                break;
            }
        }
        // Query rows start with a resolution. Other colon-delimited lines
        // (version banners, diagnostics) do not identify displays.
        let resolution = remainder.trim_start().split([',', ' ']).next().unwrap_or_default();
        if output_name.is_empty() || !resolution.split_once('x').is_some_and(|(w, h)| {
            w.parse::<u32>().is_ok() && h.parse::<u32>().is_ok()
        }) {
            continue;
        }
        let wallpaper = remainder
            .find("currently displaying: image: ")
            .map(|idx| remainder[idx + "currently displaying: image: ".len()..].trim())
            .filter(|path| !path.is_empty())
            .map(str::to_string);
        outputs.insert(output_name, wallpaper);
    }

    outputs
}

/// Run `<backend> img` to set wallpaper.
async fn run_img(
    backend: &str,
    path: &str,
    output: Option<&str>,
    transition: &TransitionConfig,
) -> anyhow::Result<()> {
    let mut cmd = tokio::process::Command::new(backend);
    cmd.arg("img").arg(path);

    if let Some(output_name) = output {
        cmd.args(["--outputs", output_name]);
    }

    cmd.args([
        "--transition-type",
        &transition.transition_type,
        "--transition-fps",
        &transition.fps.to_string(),
        "--transition-angle",
        &transition.angle.to_string(),
        "--transition-duration",
        &transition.duration.to_string(),
    ]);

    let result = cmd
        .output()
        .await
        .map_err(|e| anyhow::anyhow!("failed to run {backend} img: {e}"))?;

    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        anyhow::bail!("{backend} img failed: {stderr}");
    }

    Ok(())
}

/// Pick a random wallpaper from the given directory.
fn pick_random_wallpaper(dir: &str) -> anyhow::Result<PathBuf> {
    let dir_path = Path::new(dir);
    if !dir_path.exists() {
        anyhow::bail!("Wallpaper directory does not exist: {dir}");
    }

    let extensions = ["png", "jpg", "jpeg", "webp", "gif", "bmp"];
    let mut candidates = Vec::new();

    let entries = std::fs::read_dir(dir_path)
        .map_err(|e| anyhow::anyhow!("Failed to read wallpaper directory: {e}"))?;

    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                log::debug!("[awww] skipping dir entry: {e}");
                continue;
            }
        };
        let path = entry.path();
        if path.is_file()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && extensions.contains(&ext.to_lowercase().as_str())
        {
            candidates.push(path);
        }
    }

    if candidates.is_empty() {
        anyhow::bail!("No wallpaper files found in {dir}");
    }

    let idx = fastrand::usize(..candidates.len());
    Ok(candidates.swap_remove(idx))
}

/// Persist awww config to the TOML config file using read-modify-write.
/// Writes as `id = "awww"`. Migrates existing `id = "swww"` entries on first write.
fn persist_awww_config(
    config_path: &Path,
    wallpaper_dir: &str,
    sync: bool,
    transition: &TransitionConfig,
    mode: WallpaperMode,
) -> Result<()> {
    let content = if config_path.exists() {
        std::fs::read_to_string(config_path).unwrap_or_default()
    } else {
        String::new()
    };

    let mut root: toml::Table = toml::from_str(&content).unwrap_or_default();

    // Find or create the awww plugin entry (also migrates from "swww" id)
    let plugins = root
        .entry("plugins")
        .or_insert_with(|| toml::Value::Array(Vec::new()));

    if let toml::Value::Array(arr) = plugins {
        // Find existing entry by "awww" or legacy "swww" id
        let existing = arr.iter_mut().find(|p| {
            p.as_table()
                .and_then(|t| t.get("id"))
                .and_then(|v| v.as_str())
                .map(|id| id == "awww" || id == "swww")
                .unwrap_or(false)
        });

        let table = if let Some(entry) = existing {
            entry.as_table_mut().expect("plugin entry must be table")
        } else {
            let mut new_table = toml::Table::new();
            new_table.insert("id".to_string(), toml::Value::String("awww".to_string()));
            arr.push(toml::Value::Table(new_table));
            arr.last_mut()
                .expect("just pushed element")
                .as_table_mut()
                .expect("just inserted")
        };

        // Always write canonical id
        table.insert("id".to_string(), toml::Value::String("awww".to_string()));
        table.insert(
            "wallpaper_dir".to_string(),
            toml::Value::String(wallpaper_dir.to_string()),
        );
        table.insert("sync".to_string(), toml::Value::Boolean(sync));
        table.insert(
            "mode".to_string(),
            toml::Value::String(mode_to_str(mode).to_string()),
        );

        let mut transition_table = toml::Table::new();
        transition_table.insert(
            "transition_type".to_string(),
            toml::Value::String(transition.transition_type.clone()),
        );
        transition_table.insert(
            "fps".to_string(),
            toml::Value::Integer(i64::from(transition.fps)),
        );
        transition_table.insert(
            "angle".to_string(),
            toml::Value::Integer(i64::from(transition.angle)),
        );
        transition_table.insert(
            "duration".to_string(),
            toml::Value::Float(transition.duration),
        );
        table.insert(
            "transition".to_string(),
            toml::Value::Table(transition_table),
        );
    }

    // Ensure parent directory exists
    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent).context("failed to create config directory")?;
    }

    let serialized = toml::to_string_pretty(&root).context("failed to serialize config")?;
    std::fs::write(config_path, serialized).context("failed to write config file")?;

    log::debug!("[awww] Config persisted to {}", config_path.display());
    Ok(())
}

/// Get darkman mode via D-Bus property.
async fn get_darkman_mode(conn: &Connection) -> Result<bool> {
    let proxy = zbus::Proxy::new(
        conn,
        DARKMAN_DESTINATION,
        DARKMAN_PATH,
        "org.freedesktop.DBus.Properties",
    )
    .await
    .context("failed to create D-Bus proxy")?;

    let (value,): (zbus::zvariant::OwnedValue,) = proxy
        .call("Get", &(DARKMAN_INTERFACE, "Mode"))
        .await
        .context("failed to get Mode property")?;

    let val: zbus::zvariant::Value = value.into();
    let mode_str = if let zbus::zvariant::Value::Str(s) = val {
        s.to_string()
    } else {
        "light".to_string()
    };

    Ok(mode_str == "dark")
}

/// Monitor darkman D-Bus signals for dark/light mode changes.
/// Updates state and sends wallpaper commands when in StyleTracking mode.
async fn monitor_darkman_signals(
    state: Arc<StdMutex<AwwwState>>,
    wp_tx: tokio::sync::mpsc::Sender<WallpaperCommand>,
    notifier: EntityNotifier,
) -> Result<()> {
    loop {
        let conn = match Connection::session().await {
            Ok(c) => c,
            Err(e) => {
                log::warn!("[awww] cannot connect to session bus for darkman monitoring: {e}");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                continue;
            }
        };

        // Check if darkman is available and get initial mode
        match get_darkman_mode(&conn).await {
            Ok(dark) => {
                let mut s = lock_state(&state);
                s.style_tracking_available = true;
                s.dark_mode_active = Some(dark);
                log::info!("[awww] darkman available, dark_mode={dark}");
                // Initial apply: at login the daemon starts with a blank
                // canvas and the monitor below only fires on mode CHANGES,
                // so nothing would ever paint. Same semantics as the monitor
                // callback: StyleTracking paints regardless of `active`, and
                // run_img just logs when the backend is down.
                if s.mode == WallpaperMode::StyleTracking {
                    let subfolder = if dark { "dark" } else { "light" };
                    let dir = AwwwPlugin::expand_tilde(&s.wallpaper_dir);
                    let segment_dir = format!("{dir}/{subfolder}");
                    if let Err(e) =
                        wp_tx.try_send(WallpaperCommand::ApplyFromDir { dir: segment_dir })
                    {
                        log::warn!("[awww] failed to queue initial style-tracking wallpaper: {e}");
                    }
                }
            }
            Err(e) => {
                log::info!("[awww] darkman not available: {e}");
                // style_tracking_available stays false (set in AwwwPlugin::new)
            }
        }
        notifier.notify();

        let config = SignalMonitorConfig::builder()
            .sender(DARKMAN_DESTINATION)
            .path(DARKMAN_PATH)
            .interface(DARKMAN_INTERFACE)
            .member("ModeChanged")
            .build()?;
        let wp_tx_for_handler = wp_tx.clone();

        let result = monitor_signal(
            conn,
            config,
            state.clone(),
            notifier.clone(),
            move |msg, awww_state| {
                let new_mode_str: String = msg.body().deserialize()?;
                let dark = new_mode_str == "dark";
                let old_dark = awww_state.dark_mode_active;
                awww_state.dark_mode_active = Some(dark);
                awww_state.style_tracking_available = true;

                log::info!("[awww] darkman mode changed: dark={dark}");

                if awww_state.mode == WallpaperMode::StyleTracking && old_dark != Some(dark) {
                    let subfolder = if dark { "dark" } else { "light" };
                    let dir = AwwwPlugin::expand_tilde(&awww_state.wallpaper_dir);
                    let segment_dir = format!("{dir}/{subfolder}");
                    if let Err(e) = wp_tx_for_handler
                        .try_send(WallpaperCommand::ApplyFromDir { dir: segment_dir })
                    {
                        log::warn!("[awww] failed to queue style-tracking wallpaper: {e}");
                    }
                }
                Ok(true)
            },
        )
        .await;
        if let Err(error) = result {
            log::warn!("[awww] darkman monitor failed; reconnecting: {error}");
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

/// Day-segment timer that sleeps to the next boundary (NO POLLING).
/// Updates current_segment in state and sends wallpaper commands when in DayTracking mode.
async fn day_segment_timer(
    state: Arc<StdMutex<AwwwState>>,
    wp_tx: tokio::sync::mpsc::Sender<WallpaperCommand>,
    notifier: EntityNotifier,
) {
    loop {
        let now = Local::now();
        let current = DaySegment::from_time(now.hour(), now.minute());
        let secs_to_next = DaySegment::seconds_to_next(now.hour(), now.minute(), now.second());

        // Update current segment in state
        {
            let mut s = lock_state(&state);
            let prev_segment = s.current_segment;
            s.current_segment = Some(current);

            // Apply wallpaper if segment changed and mode is DayTracking
            if s.mode == WallpaperMode::DayTracking && prev_segment != Some(current) {
                let dir = AwwwPlugin::expand_tilde(&s.wallpaper_dir);
                let segment_dir = format!("{}/{}", dir, current.folder_name());
                if let Err(e) = wp_tx.try_send(WallpaperCommand::ApplyFromDir { dir: segment_dir })
                {
                    log::warn!("[awww] failed to queue day-segment wallpaper: {e}");
                }
            }
        }
        notifier.notify();

        log::debug!(
            "[awww] current segment: {current:?}, sleeping {secs_to_next}s to next boundary"
        );
        tokio::time::sleep(Duration::from_secs(secs_to_next)).await;
    }
}

/// Wallpaper applicator task: receives commands and applies wallpapers.
async fn wallpaper_applicator(
    mut rx: tokio::sync::mpsc::Receiver<WallpaperCommand>,
    state: Arc<StdMutex<AwwwState>>,
    notifier: EntityNotifier,
) {
    while let Some(cmd) = rx.recv().await {
        match cmd {
            WallpaperCommand::ApplyFromDir { dir } => {
                match pick_random_wallpaper(&dir) {
                    Ok(path) => {
                        let path_str = path.to_string_lossy().to_string();
                        let (backend, transition) = {
                            let s = lock_state(&state);
                            (s.backend.clone(), s.transition.clone())
                        };
                        if let Err(e) = run_img(&backend, &path_str, None, &transition).await {
                            log::error!("[awww] failed to apply wallpaper: {e}");
                            continue;
                        }
                        // Refresh state after applying
                        match run_query(&backend).await {
                            Ok(outputs) => {
                                let mut s = lock_state(&state);
                                s.outputs = outputs;
                                s.available = true;
                            }
                            Err(e) => {
                                log::warn!("[awww] refresh after apply failed: {e}");
                            }
                        }
                        notifier.notify();
                    }
                    Err(e) => {
                        log::debug!("[awww] no wallpapers in {dir}: {e} (noop)");
                    }
                }
            }
        }
    }
    log::warn!("[awww] wallpaper applicator exited");
}

/// Entry point for the daemon binary.
pub fn run() -> anyhow::Result<()> {
    PluginRunner::new("awww", &[WALLPAPER_MANAGER_ENTITY_TYPE])
        .i18n(i18n(), "plugin-name", "plugin-description")
        .run(|notifier| async move {
            // Create the wallpaper command channel BEFORE creating the plugin
            let (wp_tx, wp_rx) = tokio::sync::mpsc::channel::<WallpaperCommand>(16);

            let plugin = AwwwPlugin::new(wp_tx).await?;

            // Clone all shared handles BEFORE plugin is moved into PluginRuntime
            let state_for_darkman = plugin.state.clone();
            let state_for_timer = plugin.state.clone();
            let state_for_applicator = plugin.state.clone();
            let wp_tx_darkman = plugin.wp_tx.clone();
            let wp_tx_timer = plugin.wp_tx.clone();

            // Dark-mode D-Bus monitoring (style-tracking)
            let notifier_dark = notifier.clone();
            spawn_monitored("awww-darkman", async move {
                monitor_darkman_signals(state_for_darkman, wp_tx_darkman, notifier_dark).await
            });

            // Day-segment timer (day-tracking)
            let notifier_day = notifier.clone();
            tokio::spawn(day_segment_timer(
                state_for_timer,
                wp_tx_timer,
                notifier_day,
            ));

            // Wallpaper applicator
            let notifier_applicator = notifier.clone();
            tokio::spawn(wallpaper_applicator(
                wp_rx,
                state_for_applicator,
                notifier_applicator,
            ));

            // Daemon socket lifecycle watch (query-oracle reconcile)
            let state_for_watch = plugin.state.clone();
            let notifier_watch = notifier.clone();
            spawn_monitored("awww-socket-watch", async move {
                socket_watch_task(state_for_watch, notifier_watch).await
            });

            Ok(plugin)
        })
}

#[cfg(test)]
mod spock;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_skips_namespace_prefix_and_extracts_image() {
        let q = ": DP-1: 5120x1440, scale: 1, currently displaying: image: /home/x/w.png\n";
        let m = parse_query_outputs(q);
        assert_eq!(m.get("DP-1").and_then(|w| w.as_deref()), Some("/home/x/w.png"));
        assert!(!m.contains_key(""), "namespace prefix must not become an output name");
    }

    #[test]
    fn parse_color_state_maps_to_none_and_skips_version_line() {
        let q = "0.12.1\n: DP-1: 5120x1440, scale: 1, currently displaying: color: 000000\n";
        let m = parse_query_outputs(q);
        assert_eq!(m.len(), 1, "version line carries no output field");
        assert_eq!(m.get("DP-1"), Some(&None));
    }

    #[test]
    fn parse_plain_lines_without_prefix() {
        let q = "DP-1: 1920x1080, scale: 1, currently displaying: image: /a.jpg\n\
                 DP-2: 2560x1440, scale: 2\n";
        let m = parse_query_outputs(q);
        assert_eq!(m.get("DP-1").and_then(|w| w.as_deref()), Some("/a.jpg"));
        assert_eq!(m.get("DP-2"), Some(&None));
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn daemon_binary_matches_backend() {
        assert_eq!(backend_daemon_binary("awww"), "awww-daemon");
        assert_eq!(backend_daemon_binary("swww"), "swww-daemon");
    }

    #[test]
    fn stop_args_use_kill() {
        assert_eq!(backend_stop_args("awww"), vec!["kill"]);
        assert_eq!(backend_stop_args("swww"), vec!["kill"]);
    }
}
