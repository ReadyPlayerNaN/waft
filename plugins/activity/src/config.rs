//! Plugin settings, persisted in `~/.config/waft/activity.toml`.
//!
//! The file is owned by the plugin: waft-settings changes flow in via
//! actions and are written back here. Defaults keep tracking OFF.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Runtime-changeable settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityConfig {
    /// Whether tracking records intervals. Default false (opt-in).
    #[serde(default)]
    pub enabled: bool,
    /// Idle threshold in seconds before the session counts as idle.
    #[serde(default = "default_idle_threshold")]
    pub idle_threshold_s: u64,
    /// Whether window title changes start a new segment. Titles are logged.
    #[serde(default = "default_true")]
    pub log_titles: bool,
    /// How many days of log to keep.
    #[serde(default = "default_retention")]
    pub retention_days: u64,
    /// app_ids whose active intervals count as work. Everything else
    /// records as `other`.
    #[serde(default)]
    pub work_apps: Vec<String>,
}

fn default_idle_threshold() -> u64 {
    300
}

fn default_true() -> bool {
    true
}

fn default_retention() -> u64 {
    30
}

impl Default for ActivityConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            idle_threshold_s: default_idle_threshold(),
            log_titles: default_true(),
            retention_days: default_retention(),
            work_apps: Vec::new(),
        }
    }
}

/// Settings file location (`~/.config/waft/activity.toml`).
pub fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("waft").join("activity.toml"))
}

/// Load settings from disk; missing or unreadable file yields defaults.
pub fn load() -> ActivityConfig {
    match config_path() {
        Some(path) => load_from(&path),
        None => ActivityConfig::default(),
    }
}

/// Load settings from an explicit path (tests use isolated locations).
pub fn load_from(path: &std::path::Path) -> ActivityConfig {
    match std::fs::read_to_string(path) {
        Ok(text) => match toml::from_str(&text) {
            Ok(cfg) => cfg,
            Err(e) => {
                log::warn!("[activity/config] parse failed, using defaults: {e}");
                ActivityConfig::default()
            }
        },
        Err(_) => ActivityConfig::default(),
    }
}

/// Persist settings to disk. Failures are logged and ignored - tracking
/// must never die over a settings write.
pub fn save(config: &ActivityConfig) {
    if let Some(path) = config_path() {
        save_at(&path, config);
    }
}

/// Persist settings to an explicit path (tests use isolated locations).
pub fn save_at(path: &std::path::Path, config: &ActivityConfig) {
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        log::warn!("[activity/config] mkdir failed: {e}");
        return;
    }
    match toml::to_string_pretty(config) {
        Ok(text) => {
            // Atomic replace: a plain truncate-write leaves a corrupt
            // TOML behind if the process dies mid-write, and the config
            // watch would then read defaults and push them over the
            // live state (threshold/retention reset). Same pattern as
            // waft_config::save_projects.
            let tmp = path.with_extension("toml.tmp");
            if let Err(e) = std::fs::write(&tmp, &text) {
                log::warn!("[activity/config] tmp write failed: {e}");
                return;
            }
            if let Ok(meta) = std::fs::metadata(path) {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    &tmp,
                    std::fs::Permissions::from_mode(meta.permissions().mode()),
                );
            }
            if let Err(e) = std::fs::rename(&tmp, path) {
                log::warn!("[activity/config] replace failed: {e}");
                let _ = std::fs::remove_file(&tmp);
            }
        }
        Err(e) => log::warn!("[activity/config] serialize failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_at_replaces_atomically_without_tmp_leftover() {
        let dir = std::env::temp_dir().join(format!(
            "waft-activity-cfg-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("activity.toml");
        std::fs::write(&path, "enabled = true\n").expect("seed");
        let cfg = ActivityConfig {
            enabled: false,
            idle_threshold_s: 300,
            log_titles: true,
            retention_days: 14,
            work_apps: vec!["code".into()],
        };
        save_at(&path, &cfg);
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("idle_threshold_s = 300"));
        assert!(text.contains("enabled = false"));
        assert!(!path.with_extension("toml.tmp").exists(), "tmp consumed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_are_opt_in() {
        let cfg = ActivityConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.idle_threshold_s, 300);
        assert!(cfg.log_titles);
        assert_eq!(cfg.retention_days, 30);
    }

    #[test]
    fn toml_roundtrip() {
        let cfg = ActivityConfig {
            enabled: true,
            idle_threshold_s: 120,
            log_titles: false,
            retention_days: 7,
            work_apps: vec!["alacritty".into()],
        };
        let text = toml::to_string_pretty(&cfg).expect("serialize");
        let back: ActivityConfig = toml::from_str(&text).expect("deserialize");
        assert_eq!(back, cfg);
    }
}
