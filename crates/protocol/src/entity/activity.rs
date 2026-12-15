//! Activity tracking entities.
//!
//! The `activity-status` entity carries the live tracking state for the
//! settings page and status indicators. The activity log itself never flows
//! through entities - it lives in the plugin's SQLite database.

use serde::{Deserialize, Serialize};

/// Entity type for the live activity tracking status.
pub const ACTIVITY_STATUS_ENTITY_TYPE: &str = "activity-status";

/// Entity type carrying the `[[projects]]` container list from the
/// config. The activity plugin watches the config file and re-emits this
/// entity on change, so project-aware UIs (launcher search entries)
/// follow edits without restarts.
pub const PROJECT_CONFIG_ENTITY_TYPE: &str = "project-config";

/// One project container as published by the activity plugin. Mirrors
/// `waft_config::ProjectConfig` without a protocol dependency on it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectEntry {
    /// Project identifier (`waft-proj-<name>.slice`).
    pub name: String,
    /// Optional niri workspace placement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Browser command template (`{data_dir}`/`{config_dir}` tokens).
    #[serde(default)]
    pub browser: Vec<String>,
    /// Extra environment for project processes.
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

/// Snapshot of all configured project containers.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectList {
    pub projects: Vec<ProjectEntry>,
}

/// Live activity tracking status.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActivityStatus {
    /// Whether tracking is currently recording intervals.
    pub enabled: bool,
    /// app_id of the focused window, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_app_id: Option<String>,
    /// Title of the focused window, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_title: Option<String>,
    /// Project container of the focused window, if any (`waft project`
    /// container attribution; `None` for non-project windows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_project: Option<String>,
    /// Whether the session is currently idle (no input for the threshold).
    #[serde(default)]
    pub idle: bool,
    /// Whether the session is currently locked (logind Lock state).
    #[serde(default)]
    pub locked: bool,
    /// Active (non-idle, non-locked) time today in seconds, including the
    /// still-open current interval.
    pub today_active_seconds: u64,
    /// Work-categorized active time today in seconds (app on the work list).
    #[serde(default)]
    pub today_work_seconds: u64,
    /// Configured idle threshold in seconds.
    pub idle_threshold_s: u64,
    /// Whether window title changes are logged as separate segments.
    pub log_titles: bool,
    /// Log retention period in days.
    pub retention_days: u64,
    /// app_ids classified as work. Active intervals of these apps record
    /// with category `work`; everything else records as `other`.
    #[serde(default)]
    pub work_apps: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_status_serde_roundtrip() {
        let status = ActivityStatus {
            enabled: true,
            current_app_id: Some("firefox".into()),
            current_title: Some("Example - Mozilla Firefox".into()),
            current_project: None,
            idle: false,
            locked: false,
            today_active_seconds: 3600,
            today_work_seconds: 2700,
            idle_threshold_s: 300,
            log_titles: true,
            retention_days: 30,
            work_apps: vec!["alacritty".into()],
        };
        let json = serde_json::to_string(&status).expect("serialize");
        let back: ActivityStatus = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, status);
    }

    #[test]
    fn activity_status_serde_minimal() {
        let json = r#"{"enabled":false,"today_active_seconds":0,"idle_threshold_s":300,"log_titles":false,"retention_days":30}"#;
        let back: ActivityStatus = serde_json::from_str(json).expect("deserialize");
        assert!(!back.enabled);
        assert_eq!(back.current_app_id, None);
        assert!(!back.idle);
        assert!(!back.locked);
    }
}
