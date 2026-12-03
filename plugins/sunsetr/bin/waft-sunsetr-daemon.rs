//! Sunsetr plugin — night light toggle.
//!
//! Provides a `night-light` entity via the sunsetr CLI tool.
//! Features:
//! - Toggle sunsetr on/off
//! - Display current period (day/night) and next transition time
//! - Preset selection
//! - Live event stream via `sunsetr S --json --follow`
//!
//! Configuration (in ~/.config/waft/config.toml):
//! ```toml
//! [[plugins]]
//! id = "sunsetr"
//! ```

use std::sync::LazyLock;

use anyhow::{Context, Result};
use log::{debug, info, warn};
use std::collections::HashMap;
use std::io::BufRead;
use std::process::Stdio;

static I18N: LazyLock<waft_i18n::I18n> = LazyLock::new(|| {
    waft_i18n::I18n::new(&[
        ("en-US", include_str!("../locales/en-US/sunsetr.ftl")),
        ("cs-CZ", include_str!("../locales/cs-CZ/sunsetr.ftl")),
    ])
});

fn i18n() -> &'static waft_i18n::I18n {
    &I18N
}

use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use sunsetr::config as sunsetr_config;
use waft_plugin::*;

const ERR_NO_PROCESS: &str = "no sunsetr process is running";
const ERR_ALREADY_RUNNING: &str = "sunsetr is already running";

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct SunsetrState {
    /// True if sunsetr process is running
    active: bool,
    /// Current period ("day", "night", or custom)
    period: Option<String>,
    /// Next transition time (HH:MM)
    next_transition: Option<String>,
    /// Available presets
    presets: Vec<String>,
    /// Currently active preset (None = default)
    active_preset: Option<String>,
}

// ---------------------------------------------------------------------------
// CLI IPC helpers
// ---------------------------------------------------------------------------

async fn run_sunsetr(args: &[&str]) -> Result<(i32, String, String)> {
    let output = tokio::process::Command::new("sunsetr")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| anyhow::anyhow!("Failed to run sunsetr {args:?}: {e}"))?;

    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    Ok((code, stdout, stderr))
}

async fn run_ipc_variants(variants: &[&[&str]]) -> Result<()> {
    let mut errors: Vec<String> = Vec::new();

    for args in variants {
        let (code, _stdout, stderr) = run_sunsetr(args).await?;
        if code == 0 {
            return Ok(());
        }
        errors.push(format!("args={args:?} code={code} stderr={stderr}"));
    }

    anyhow::bail!("sunsetr command failed: {}", errors.join(" | "))
}

fn is_already_running_error(s: &str) -> bool {
    s.to_lowercase().contains(ERR_ALREADY_RUNNING)
}

async fn ipc_start() -> Result<()> {
    let (code, stdout, stderr) = run_sunsetr(&["-b"]).await?;
    if code == 0 {
        return Ok(());
    }

    let combined = format!("{stdout}\n{stderr}");
    if is_already_running_error(&combined) {
        return Ok(());
    }

    anyhow::bail!(
        "sunsetr command failed: args={:?} code={} stderr={}",
        ["-b"],
        code,
        stderr
    )
}

async fn ipc_stop() -> Result<()> {
    run_ipc_variants(&[&["stop"], &["off"]]).await
}

#[derive(Debug, Clone, serde::Deserialize)]
struct SunsetrJsonEvent {
    period: Option<String>,
    next_period: Option<String>,
    to_period: Option<String>,
    active_preset: Option<String>,
}

fn is_no_process_error(s: &str) -> bool {
    s.to_lowercase().contains(ERR_NO_PROCESS)
}

/// Parse an RFC3339 timestamp into HH:MM.
fn hhmm_from_rfc3339(ts: &str) -> Option<String> {
    let t_pos = ts.find('T')?;
    let time = ts.get(t_pos + 1..)?;
    if time.len() < 5 {
        return None;
    }

    let hhmm = &time[..5];
    let bytes = hhmm.as_bytes();
    if bytes.len() != 5 {
        return None;
    }

    if !(bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2] == b':'
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit())
    {
        return None;
    }

    let hh = ((bytes[0] - b'0') as u32) * 10 + ((bytes[1] - b'0') as u32);
    let mm = ((bytes[3] - b'0') as u32) * 10 + ((bytes[4] - b'0') as u32);

    if hh < 24 && mm < 60 {
        Some(hhmm.to_string())
    } else {
        None
    }
}

/// Parse status JSON into state fields.
fn parse_status_event(ev: &SunsetrJsonEvent) -> (Option<String>, Option<String>) {
    let period = ev
        .period
        .as_deref()
        .or(ev.to_period.as_deref())
        .map(std::string::ToString::to_string);

    let next_transition = ev.next_period.as_deref().and_then(hhmm_from_rfc3339);

    (period, next_transition)
}

fn normalized_active_preset(active_preset: &Option<String>) -> Option<String> {
    active_preset.as_ref().and_then(|p| {
        if p == "default" {
            None
        } else {
            Some(p.clone())
        }
    })
}

fn apply_follow_event(state: &mut SunsetrState, ev: &SunsetrJsonEvent) -> bool {
    let (period, next_transition) = parse_status_event(ev);
    let active_preset = normalized_active_preset(&ev.active_preset);

    let changed = !state.active
        || state.period != period
        || state.next_transition != next_transition
        || state.active_preset != active_preset;

    if changed {
        state.active = true;
        state.period = period;
        state.next_transition = next_transition;
        state.active_preset = active_preset;
    }

    changed
}

fn apply_follow_exit(state: &mut SunsetrState) -> bool {
    let changed = state.active
        || state.period.is_some()
        || state.next_transition.is_some()
        || state.active_preset.is_some();

    if changed {
        state.active = false;
        state.period = None;
        state.next_transition = None;
        state.active_preset = None;
    }

    changed
}

async fn ipc_status_raw() -> Result<Option<SunsetrJsonEvent>> {
    let (code, stdout, stderr) = run_sunsetr(&["S", "--json"]).await?;

    if code != 0 {
        let combined_lc = format!("{stderr}\n{stdout}").to_lowercase();
        if combined_lc.contains(ERR_NO_PROCESS) {
            return Ok(None);
        }
        anyhow::bail!("sunsetr S --json failed (code {code}): {stderr}");
    }

    let json = match stdout.find('{') {
        Some(idx) => &stdout[idx..],
        None => {
            if stdout.to_lowercase().contains(ERR_NO_PROCESS) {
                return Ok(None);
            }
            anyhow::bail!("sunsetr S --json returned no JSON payload");
        }
    };

    let ev: SunsetrJsonEvent = serde_json::from_str(json)
        .map_err(|e| anyhow::anyhow!("Failed to parse sunsetr JSON status: {e}"))?;
    Ok(Some(ev))
}

async fn ipc_status() -> Result<(bool, Option<String>, Option<String>, Option<String>)> {
    match ipc_status_raw().await? {
        Some(ev) => {
            let (period, next_transition) = parse_status_event(&ev);
            let active_preset = normalized_active_preset(&ev.active_preset);
            Ok((true, period, next_transition, active_preset))
        }
        None => Ok((false, None, None, None)),
    }
}

async fn query_presets() -> Result<Vec<String>> {
    let (code, stdout, stderr) = run_sunsetr(&["preset", "list"]).await?;

    if code != 0 {
        anyhow::bail!("sunsetr preset list failed (code {code}): {stderr}");
    }

    let presets: Vec<String> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(std::string::ToString::to_string)
        .collect();

    Ok(presets)
}

async fn set_preset(preset_name: &str) -> Result<()> {
    let (code, _stdout, stderr) = run_sunsetr(&["preset", preset_name]).await?;

    if code != 0 {
        anyhow::bail!("sunsetr preset {preset_name} failed (code {code}): {stderr}");
    }

    Ok(())
}

/// Query all config fields from sunsetr via `sunsetr get --json all`.
async fn query_config(target: &str) -> Result<HashMap<String, String>> {
    let (code, stdout, stderr) = run_sunsetr(&["get", "--target", target, "--json", "all"]).await?;

    if code != 0 {
        anyhow::bail!("sunsetr get --json all failed (code {code}): {stderr}");
    }

    let json_start = match stdout.find('{') {
        Some(idx) => &stdout[idx..],
        None => {
            anyhow::bail!("sunsetr get --json all returned no JSON payload");
        }
    };

    let values: HashMap<String, serde_json::Value> = serde_json::from_str(json_start)
        .map_err(|e| anyhow::anyhow!("Failed to parse sunsetr config JSON: {e}"))?;

    // Convert all values to strings (sunsetr returns mixed types)
    let string_values: HashMap<String, String> = values
        .into_iter()
        .map(|(k, v)| {
            let s = match &v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                other => other.to_string(),
            };
            (k, s)
        })
        .collect();

    Ok(string_values)
}

fn backoff_duration(attempt: usize) -> Duration {
    let ms = match attempt {
        0 => 50,
        1 => 75,
        2 => 100,
        3 => 125,
        4 => 150,
        5 => 200,
        6 => 250,
        _ => 300,
    };
    Duration::from_millis(ms)
}

/// Wait for sunsetr to become ready after starting it.
async fn refresh_after_start() -> Result<(bool, Option<String>, Option<String>, Option<String>)> {
    let mut last_err: Option<anyhow::Error> = None;

    for attempt in 0..20 {
        match ipc_status().await {
            Ok((true, period, next_transition, active_preset)) => {
                return Ok((true, period, next_transition, active_preset));
            }
            Ok((false, ..)) => {
                // not-ready, retry
            }
            Err(e) => {
                if !is_no_process_error(&e.to_string()) {
                    last_err = Some(e);
                }
            }
        }

        tokio::time::sleep(backoff_duration(attempt)).await;
    }

    if let Some(e) = last_err {
        return Err(e);
    }

    anyhow::bail!("sunsetr did not become ready in time");
}

// ---------------------------------------------------------------------------
// Plugin
// ---------------------------------------------------------------------------

struct SunsetrPlugin {
    state: Arc<StdMutex<SunsetrState>>,
    config_values: Arc<StdMutex<Option<HashMap<String, String>>>>,
    current_target: Arc<StdMutex<String>>,
    follow_running: Arc<StdMutex<bool>>,
    notifier: Arc<StdMutex<Option<EntityNotifier>>>,
}

impl SunsetrPlugin {
    fn new(
        state: Arc<StdMutex<SunsetrState>>,
        config_values: Arc<StdMutex<Option<HashMap<String, String>>>>,
        current_target: Arc<StdMutex<String>>,
        follow_running: Arc<StdMutex<bool>>,
        notifier: Arc<StdMutex<Option<EntityNotifier>>>,
    ) -> Self {
        Self {
            state,
            config_values,
            current_target,
            follow_running,
            notifier,
        }
    }

    fn ensure_follow_task(&self) {
        let Some(notifier) = self.notifier.lock_or_recover().clone() else {
            warn!("[sunsetr] notifier unavailable; cannot start follow task yet");
            return;
        };

        spawn_follow_task(self.state.clone(), notifier, self.follow_running.clone());
    }

    fn get_state(&self) -> SunsetrState {
        self.state.lock_or_recover().clone()
    }

    fn get_target(&self) -> String {
        self.current_target.lock_or_recover().clone()
    }

    fn config_entity(&self) -> Option<Entity> {
        let values = self.config_values.lock_or_recover().clone();

        let values = values?;
        let target = self.get_target();
        let config_data = sunsetr_config::build_config_entity(&target, &values);

        Some(Entity::new(
            Urn::new(
                "sunsetr",
                entity::display::NIGHT_LIGHT_CONFIG_ENTITY_TYPE,
                &target,
            ),
            entity::display::NIGHT_LIGHT_CONFIG_ENTITY_TYPE,
            &config_data,
        ))
    }
}

#[async_trait::async_trait]
impl Plugin for SunsetrPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        let state = self.get_state();
        let night_light = entity::display::NightLight {
            active: state.active,
            period: state.period,
            next_transition: state.next_transition,
            presets: state.presets,
            active_preset: state.active_preset,
        };
        let mut entities = vec![Entity::new(
            Urn::new(
                "sunsetr",
                entity::display::NIGHT_LIGHT_ENTITY_TYPE,
                "default",
            ),
            entity::display::NIGHT_LIGHT_ENTITY_TYPE,
            &night_light,
        )];

        if let Some(config_entity) = self.config_entity() {
            entities.push(config_entity);
        }

        entities
    }

    async fn handle_action(
        &self,
        _urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        match action.as_str() {
            "toggle" => {
                let currently_active = match ipc_status().await {
                    Ok((active, period, next_transition, active_preset)) => {
                        let mut state = self.state.lock_or_recover();
                        state.active = active;
                        state.period = period;
                        state.next_transition = next_transition;
                        state.active_preset = active_preset;
                        active
                    }
                    Err(e) => {
                        warn!("[sunsetr] Failed to refresh status before toggle: {e}");
                        self.get_state().active
                    }
                };

                let result = if currently_active {
                    // Stop sunsetr
                    match ipc_stop().await {
                        Ok(()) => ipc_status().await,
                        Err(e) => Err(e),
                    }
                } else {
                    // Start sunsetr
                    match ipc_start().await {
                        Ok(()) => refresh_after_start().await,
                        Err(e) => Err(e),
                    }
                };

                // Update state from result
                let became_active = {
                    let mut state = self.state.lock_or_recover();

                    match result {
                        Ok((active, period, next_transition, active_preset)) => {
                            state.active = active;
                            state.period = period;
                            state.next_transition = next_transition;
                            if let Some(preset) = active_preset {
                                state.active_preset = Some(preset);
                            }
                            active
                        }
                        Err(e) => {
                            log::error!("[sunsetr] toggle action failed: {e}");
                            return Err(e);
                        }
                    }
                };

                // Refresh presets when becoming active (lock dropped above)
                if became_active {
                    self.ensure_follow_task();
                    if let Ok(presets) = query_presets().await {
                        let mut state = self.state.lock_or_recover();
                        state.presets = presets;
                    }
                }
            }
            "select_preset" => {
                let preset_name = params
                    .as_str()
                    .context("select_preset requires string parameter")?
                    .to_string();

                debug!("[sunsetr] Selecting preset: {preset_name}");

                if preset_name == "default" {
                    if let Err(e) = set_preset("default").await {
                        warn!("[sunsetr] preset switch to 'default' failed: {e}");
                        return Err(e);
                    } else {
                        self.state.lock_or_recover().active_preset = None;
                    }
                } else if let Err(e) = set_preset(&preset_name).await {
                    warn!("[sunsetr] preset switch to '{preset_name}' failed: {e}");
                    return Err(e);
                } else {
                    self.state.lock_or_recover().active_preset = Some(preset_name);
                }
            }
            "update_config" => {
                let field = params
                    .get("field")
                    .and_then(|v| v.as_str())
                    .context("update_config requires 'field' parameter")?
                    .to_string();
                let value = params
                    .get("value")
                    .and_then(|v| v.as_str())
                    .context("update_config requires 'value' string parameter")?
                    .to_string();

                if !sunsetr_config::validate_field_name(&field) {
                    anyhow::bail!("Unknown config field: {field}");
                }

                let target = self.get_target();
                debug!("[sunsetr] Updating config: {field}={value} (target={target})");

                let arg = format!("{field}={value}");
                let (code, _stdout, stderr) =
                    run_sunsetr(&["set", "--target", &target, &arg]).await?;

                if code != 0 {
                    anyhow::bail!("sunsetr set failed (code {code}): {stderr}");
                }

                // Re-query config to capture side effects
                match query_config(&target).await {
                    Ok(values) => {
                        *self.config_values.lock_or_recover() = Some(values);
                    }
                    Err(e) => {
                        warn!("[sunsetr] Failed to re-query config after update: {e}");
                    }
                }
            }
            "load_preset" => {
                let preset_name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .context("load_preset requires 'name' parameter")?
                    .to_string();

                debug!("[sunsetr] Loading preset config: {preset_name}");

                // Query the preset's config
                match query_config(&preset_name).await {
                    Ok(values) => {
                        *self.current_target.lock_or_recover() = preset_name.clone();
                        *self.config_values.lock_or_recover() = Some(values);
                    }
                    Err(e) => {
                        anyhow::bail!("Failed to load preset config: {e}");
                    }
                }
            }
            "create_preset" => {
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .context("create_preset requires 'name' parameter")?
                    .to_string();

                if name.is_empty() || name == "default" || name.contains(' ') {
                    anyhow::bail!("Invalid preset name");
                }

                debug!("[sunsetr] Creating preset: {name}");

                let (code, _stdout, stderr) = run_sunsetr(&["preset", &name]).await?;

                if code != 0 {
                    anyhow::bail!("Failed to create preset (code {code}): {stderr}");
                }

                // Refresh presets list
                if let Ok(presets) = query_presets().await {
                    self.state.lock_or_recover().presets = presets;
                }

                // Query the new preset's config
                if let Ok(values) = query_config(&name).await {
                    *self.current_target.lock_or_recover() = name;
                    *self.config_values.lock_or_recover() = Some(values);
                }
            }
            "delete_preset" => {
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .context("delete_preset requires 'name' parameter")?
                    .to_string();

                if name == "default" {
                    anyhow::bail!("Cannot delete default preset");
                }

                debug!("[sunsetr] Deleting preset: {name}");

                let preset_path = dirs::config_dir()
                    .context("No config directory")?
                    .join(format!("sunsetr/presets/{name}.toml"));

                if preset_path.exists() {
                    std::fs::remove_file(&preset_path).with_context(|| {
                        format!("Failed to delete preset file: {}", preset_path.display())
                    })?;
                }

                // Switch to default
                *self.current_target.lock_or_recover() = "default".to_string();

                // Refresh presets list
                if let Ok(presets) = query_presets().await {
                    self.state.lock_or_recover().presets = presets;
                }

                // Query default config
                if let Ok(values) = query_config("default").await {
                    *self.config_values.lock_or_recover() = Some(values);
                }
            }
            _ => {}
        }

        Ok(serde_json::Value::Null)
    }
}

// ---------------------------------------------------------------------------
// Follow task -- live event stream from sunsetr
// ---------------------------------------------------------------------------

fn spawn_follow_task(
    state: Arc<StdMutex<SunsetrState>>,
    notifier: EntityNotifier,
    follow_running: Arc<StdMutex<bool>>,
) {
    {
        let mut running = follow_running.lock_or_recover();
        if *running {
            return;
        }
        *running = true;
    }

    std::thread::spawn(move || {
        let mut child = match std::process::Command::new("sunsetr")
            .args(["S", "--json", "--follow"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                *follow_running.lock_or_recover() = false;
                warn!("[sunsetr] follow spawn failed: {e}");
                return;
            }
        };

        let Some(stdout) = child.stdout.take() else {
            *follow_running.lock_or_recover() = false;
            warn!("[sunsetr] follow stdout missing");
            let _ = child.wait();
            return;
        };

        let reader = std::io::BufReader::new(stdout);
        for line_result in reader.lines() {
            let line = match line_result {
                Ok(l) => l,
                Err(e) => {
                    debug!("[sunsetr] follow read error: {e}");
                    break;
                }
            };

            let ev: SunsetrJsonEvent = match serde_json::from_str(&line) {
                Ok(e) => e,
                Err(e) => {
                    debug!("[sunsetr] follow parse error: {e}");
                    continue;
                }
            };

            let mut state_guard = state.lock_or_recover();
            if apply_follow_event(&mut state_guard, &ev) {
                drop(state_guard);
                notifier.notify();
            }
        }

        let _ = child.wait();
        *follow_running.lock_or_recover() = false;

        let mut state_guard = state.lock_or_recover();
        if apply_follow_exit(&mut state_guard) {
            drop(state_guard);
            notifier.notify();
        }

        debug!("[sunsetr] follow task stopped");
    });
}

fn binary_available() -> bool {
    match std::process::Command::new("sunsetr")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true, // binary exists but failed for other reason
    }
}

fn main() -> Result<()> {
    // Check binary availability before PluginRunner starts the tokio runtime
    // (handle_provides_i18n runs first inside PluginRunner, so this is fine)
    if waft_plugin::manifest::handle_provides_i18n(
        &[
            entity::display::NIGHT_LIGHT_ENTITY_TYPE,
            entity::display::NIGHT_LIGHT_CONFIG_ENTITY_TYPE,
        ],
        i18n(),
        "plugin-name",
        "plugin-description",
        &[],
    ) {
        return Ok(());
    }

    waft_plugin::init_plugin_logger("info");

    info!("Starting sunsetr plugin...");

    if !binary_available() {
        info!("[sunsetr] sunsetr binary not found, exiting");
        return Ok(());
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("failed to create tokio runtime")?;
    rt.block_on(async {
        // Query initial status
        let (active, period, next_transition, active_preset) =
            ipc_status().await.unwrap_or((false, None, None, None));
        info!("[sunsetr] Initial status: active={active}");

        // Query presets if active
        let presets = if active {
            query_presets().await.unwrap_or_default()
        } else {
            Vec::new()
        };

        // Query config if active
        let config_values = if active {
            match query_config("default").await {
                Ok(vals) => Some(vals),
                Err(e) => {
                    warn!("[sunsetr] Failed to query initial config: {e}");
                    None
                }
            }
        } else {
            None
        };

        let state = Arc::new(StdMutex::new(SunsetrState {
            active,
            period,
            next_transition,
            presets,
            active_preset,
        }));

        let config_values = Arc::new(StdMutex::new(config_values));
        let current_target = Arc::new(StdMutex::new("default".to_string()));
        let follow_running = Arc::new(StdMutex::new(false));
        let notifier_slot = Arc::new(StdMutex::new(None));

        let plugin = SunsetrPlugin::new(
            state.clone(),
            config_values,
            current_target,
            follow_running.clone(),
            notifier_slot.clone(),
        );
        let (runtime, notifier) = PluginRuntime::new("sunsetr", plugin);
        *notifier_slot.lock_or_recover() = Some(notifier.clone());

        // Spawn follow task to monitor sunsetr events.
        // Clone the notifier: the follow task's clone will be dropped when sunsetr
        // stops, but the original keeps the watch channel open so the runtime
        // doesn't interpret a closed channel as a shutdown signal.
        spawn_follow_task(state, notifier.clone(), follow_running);

        // Keep `notifier` alive for the duration of the runtime. When the user
        // toggles sunsetr off, the follow subprocess exits and drops its clone,
        // but the runtime continues because this reference still holds the
        // watch::Sender open.
        let _notifier = notifier;

        runtime.run().await?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn already_running_error_is_detected() {
        assert!(is_already_running_error(
            "sunsetr is already running (PID: 123)"
        ));
        assert!(!is_already_running_error("some other failure"));
    }

    #[test]
    fn follow_event_marks_state_active_and_normalizes_default_preset() {
        let mut state = SunsetrState::default();
        let ev = SunsetrJsonEvent {
            period: Some("day".to_string()),
            next_period: Some("2026-08-06T19:35:18.000817370+02:00".to_string()),
            to_period: None,
            active_preset: Some("default".to_string()),
        };

        assert!(apply_follow_event(&mut state, &ev));
        assert!(state.active);
        assert_eq!(state.period.as_deref(), Some("day"));
        assert_eq!(state.next_transition.as_deref(), Some("19:35"));
        assert_eq!(state.active_preset, None);
    }

    #[test]
    fn follow_exit_clears_runtime_state() {
        let mut state = SunsetrState {
            active: true,
            period: Some("night".to_string()),
            next_transition: Some("06:00".to_string()),
            presets: vec!["warm".to_string()],
            active_preset: Some("warm".to_string()),
        };

        assert!(apply_follow_exit(&mut state));
        assert!(!state.active);
        assert_eq!(state.period, None);
        assert_eq!(state.next_transition, None);
        assert_eq!(state.active_preset, None);
        assert_eq!(state.presets, vec!["warm".to_string()]);
    }
}
