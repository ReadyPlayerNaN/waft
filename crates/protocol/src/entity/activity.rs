//! Activity tracking entities.
//!
//! The `activity-status` entity carries the live tracking state for the
//! settings page and status indicators. The activity log itself never flows
//! through entities - it lives in the plugin's SQLite database.

use serde::{Deserialize, Serialize};

/// Entity type for the live activity tracking status.
pub const ACTIVITY_STATUS_ENTITY_TYPE: &str = "activity-status";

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
    /// Whether the session is currently idle (no input for the threshold).
    #[serde(default)]
    pub idle: bool,
    /// Whether the session is currently locked (logind Lock state).
    #[serde(default)]
    pub locked: bool,
    /// Active (non-idle, non-locked) time today in seconds, including the
    /// still-open current interval.
    pub today_active_seconds: u64,
    /// Configured idle threshold in seconds.
    pub idle_threshold_s: u64,
    /// Whether window title changes are logged as separate segments.
    pub log_titles: bool,
    /// Log retention period in days.
    pub retention_days: u64,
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
            idle: false,
            locked: false,
            today_active_seconds: 3600,
            idle_threshold_s: 300,
            log_titles: true,
            retention_days: 30,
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
