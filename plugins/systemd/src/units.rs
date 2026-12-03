//! Pure unit-file layer: systemd unit naming, unit-file parsing, schedule
//! and environment parsing, and unit content generation. No D-Bus, no I/O
//! beyond `dirs` lookups - everything here is unit-testable without a session.

use std::collections::HashMap;
use std::path::PathBuf;

use waft_protocol::entity::session::{RestartPolicy, ScheduleKind};

/// Strip the `.service` suffix from a unit name for use as URN ID.
pub fn unit_to_urn_id(unit: &str) -> String {
    unit.strip_suffix(".service").unwrap_or(unit).to_string()
}

/// Reconstruct the full unit name from a URN ID.
pub fn urn_id_to_unit(id: &str) -> String {
    if id.ends_with(".service") {
        id.to_string()
    } else {
        format!("{id}.service")
    }
}

/// Map `UnitFileState` string to a boolean `enabled` value.
/// "enabled", "enabled-runtime", and "transient" are considered enabled.
pub fn unit_file_state_to_enabled(state: &str) -> bool {
    matches!(state, "enabled" | "enabled-runtime" | "transient")
}

/// Get the user systemd unit directory (`~/.config/systemd/user/`).
pub fn user_unit_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|c| c.join("systemd").join("user"))
}

/// Parse a systemd unit file into sections with key-value pairs.
/// Keys can appear multiple times, so values are stored as `Vec<String>`.
pub fn parse_unit_file(content: &str) -> HashMap<String, HashMap<String, Vec<String>>> {
    let mut sections: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
    let mut current_section = String::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            current_section = line[1..line.len() - 1].to_string();
            continue;
        }
        if current_section.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            sections
                .entry(current_section.clone())
                .or_default()
                .entry(key.trim().to_string())
                .or_default()
                .push(value.trim().to_string());
        }
    }

    sections
}

/// Get the first value for a key in a parsed unit file section.
pub fn section_get<'a>(
    sections: &'a HashMap<String, HashMap<String, Vec<String>>>,
    section: &str,
    key: &str,
) -> Option<&'a str> {
    sections
        .get(section)?
        .get(key)?
        .first()
        .map(std::string::String::as_str)
}

/// Get all values for a key in a parsed unit file section.
pub fn section_get_all<'a>(
    sections: &'a HashMap<String, HashMap<String, Vec<String>>>,
    section: &str,
    key: &str,
) -> Vec<&'a str> {
    sections
        .get(section)
        .and_then(|s| s.get(key))
        .map(|v| v.iter().map(std::string::String::as_str).collect())
        .unwrap_or_default()
}

/// Parse a duration string like "300s", "5m", "1h" into seconds.
pub fn parse_duration_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(n) = s.strip_suffix('s') {
        n.trim().parse().ok()
    } else if let Some(n) = s.strip_suffix('m') {
        n.trim().parse::<u64>().ok().map(|v| v * 60)
    } else if let Some(n) = s.strip_suffix('h') {
        n.trim().parse::<u64>().ok().map(|v| v * 3600)
    } else {
        // Bare number treated as seconds
        s.parse().ok()
    }
}

/// Parse the schedule from a timer unit file's [Timer] section.
pub fn parse_schedule(sections: &HashMap<String, HashMap<String, Vec<String>>>) -> ScheduleKind {
    if let Some(spec) = section_get(sections, "Timer", "OnCalendar") {
        let persistent = section_get(sections, "Timer", "Persistent")
            .map(|v| v.eq_ignore_ascii_case("true") || v == "yes")
            .unwrap_or(false);
        ScheduleKind::Calendar {
            spec: spec.to_string(),
            persistent,
        }
    } else {
        ScheduleKind::Relative {
            on_boot_sec: section_get(sections, "Timer", "OnBootSec").and_then(parse_duration_secs),
            on_startup_sec: section_get(sections, "Timer", "OnStartupSec")
                .and_then(parse_duration_secs),
            on_unit_active_sec: section_get(sections, "Timer", "OnUnitActiveSec")
                .and_then(parse_duration_secs),
        }
    }
}

/// Parse environment directives from a service file.
/// Handles `Environment="KEY=val"` and `Environment=KEY=val`.
pub fn parse_environment(values: &[&str]) -> Vec<(String, String)> {
    let mut env = Vec::new();
    for val in values {
        // Strip surrounding quotes if present
        let val = val.trim_matches('"');
        if let Some((k, v)) = val.split_once('=') {
            env.push((k.to_string(), v.to_string()));
        }
    }
    env
}

/// Parse a `RestartPolicy` from a string value.
pub fn parse_restart_policy(s: &str) -> RestartPolicy {
    match s {
        "on-failure" => RestartPolicy::OnFailure,
        "always" => RestartPolicy::Always,
        _ => RestartPolicy::No,
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use waft_protocol::entity::session::UserTimer;

    use crate::timers::{build_service_unit_content, build_timer_unit_content};

    #[test]
    fn unit_to_urn_id_strips_service_suffix() {
        assert_eq!(unit_to_urn_id("pipewire.service"), "pipewire");
        assert_eq!(unit_to_urn_id("wireplumber.service"), "wireplumber");
    }

    #[test]
    fn unit_to_urn_id_preserves_non_service() {
        assert_eq!(unit_to_urn_id("pipewire.socket"), "pipewire.socket");
        assert_eq!(unit_to_urn_id("pipewire"), "pipewire");
    }

    #[test]
    fn urn_id_to_unit_appends_service_suffix() {
        assert_eq!(urn_id_to_unit("pipewire"), "pipewire.service");
        assert_eq!(urn_id_to_unit("wireplumber"), "wireplumber.service");
    }

    #[test]
    fn urn_id_to_unit_preserves_existing_suffix() {
        assert_eq!(urn_id_to_unit("pipewire.service"), "pipewire.service");
    }

    #[test]
    fn enabled_state_mapping() {
        assert!(unit_file_state_to_enabled("enabled"));
        assert!(unit_file_state_to_enabled("enabled-runtime"));
        assert!(!unit_file_state_to_enabled("disabled"));
        assert!(!unit_file_state_to_enabled("static"));
        assert!(!unit_file_state_to_enabled("masked"));
        assert!(!unit_file_state_to_enabled("indirect"));
    }

    #[test]
    fn parse_unit_file_basic() {
        let content = "\
[Unit]
Description=My timer

[Timer]
OnCalendar=daily
Persistent=true

[Install]
WantedBy=timers.target
";
        let sections = parse_unit_file(content);
        assert_eq!(
            section_get(&sections, "Unit", "Description"),
            Some("My timer")
        );
        assert_eq!(section_get(&sections, "Timer", "OnCalendar"), Some("daily"));
        assert_eq!(section_get(&sections, "Timer", "Persistent"), Some("true"));
        assert_eq!(
            section_get(&sections, "Install", "WantedBy"),
            Some("timers.target")
        );
    }

    #[test]
    fn parse_unit_file_ignores_comments() {
        let content = "\
[Unit]
# This is a comment
Description=Test
; Another comment
";
        let sections = parse_unit_file(content);
        assert_eq!(section_get(&sections, "Unit", "Description"), Some("Test"));
    }

    #[test]
    fn parse_unit_file_multiple_values() {
        let content = "\
[Service]
Environment=\"FOO=bar\"
Environment=\"BAZ=qux\"
";
        let sections = parse_unit_file(content);
        let envs = section_get_all(&sections, "Service", "Environment");
        assert_eq!(envs.len(), 2);
        assert_eq!(envs[0], "\"FOO=bar\"");
        assert_eq!(envs[1], "\"BAZ=qux\"");
    }

    #[test]
    fn parse_duration_secs_various() {
        assert_eq!(parse_duration_secs("300s"), Some(300));
        assert_eq!(parse_duration_secs("5m"), Some(300));
        assert_eq!(parse_duration_secs("1h"), Some(3600));
        assert_eq!(parse_duration_secs("42"), Some(42));
        assert_eq!(parse_duration_secs("abc"), None);
    }

    #[test]
    fn parse_schedule_calendar() {
        let content = "\
[Timer]
OnCalendar=*-*-* 03:00:00
Persistent=true
";
        let sections = parse_unit_file(content);
        let schedule = parse_schedule(&sections);
        assert_eq!(
            schedule,
            ScheduleKind::Calendar {
                spec: "*-*-* 03:00:00".to_string(),
                persistent: true,
            }
        );
    }

    #[test]
    fn parse_schedule_relative() {
        let content = "\
[Timer]
OnBootSec=300s
OnUnitActiveSec=1h
";
        let sections = parse_unit_file(content);
        let schedule = parse_schedule(&sections);
        assert_eq!(
            schedule,
            ScheduleKind::Relative {
                on_boot_sec: Some(300),
                on_startup_sec: None,
                on_unit_active_sec: Some(3600),
            }
        );
    }

    #[test]
    fn parse_environment_values() {
        let envs = parse_environment(&["\"FOO=bar\"", "BAZ=qux"]);
        assert_eq!(
            envs,
            vec![
                ("FOO".to_string(), "bar".to_string()),
                ("BAZ".to_string(), "qux".to_string()),
            ]
        );
    }

    #[test]
    fn parse_restart_policy_values() {
        assert_eq!(parse_restart_policy("no"), RestartPolicy::No);
        assert_eq!(parse_restart_policy("on-failure"), RestartPolicy::OnFailure);
        assert_eq!(parse_restart_policy("always"), RestartPolicy::Always);
        assert_eq!(parse_restart_policy("unknown"), RestartPolicy::No);
    }

    #[test]
    fn build_timer_unit_calendar() {
        let timer = UserTimer {
            name: "test".to_string(),
            description: "Test timer".to_string(),
            enabled: true,
            active: false,
            schedule: ScheduleKind::Calendar {
                spec: "daily".to_string(),
                persistent: true,
            },
            last_trigger: None,
            next_elapse: None,
            last_exit_code: None,
            command: "/bin/true".to_string(),
            working_directory: None,
            environment: vec![],
            after: vec![],
            restart: RestartPolicy::No,
            cpu_quota: None,
            memory_limit: None,
        };

        let content = build_timer_unit_content(&timer);
        assert!(content.contains("OnCalendar=daily"));
        assert!(content.contains("Persistent=true"));
        assert!(content.contains("Description=Test timer"));
        assert!(content.contains("WantedBy=timers.target"));
    }

    #[test]
    fn build_timer_unit_relative() {
        let timer = UserTimer {
            name: "test".to_string(),
            description: "Relative timer".to_string(),
            enabled: true,
            active: false,
            schedule: ScheduleKind::Relative {
                on_boot_sec: Some(60),
                on_startup_sec: None,
                on_unit_active_sec: Some(3600),
            },
            last_trigger: None,
            next_elapse: None,
            last_exit_code: None,
            command: "/bin/true".to_string(),
            working_directory: None,
            environment: vec![],
            after: vec![],
            restart: RestartPolicy::No,
            cpu_quota: None,
            memory_limit: None,
        };

        let content = build_timer_unit_content(&timer);
        assert!(content.contains("OnBootSec=60s"));
        assert!(content.contains("OnUnitActiveSec=3600s"));
        assert!(!content.contains("OnStartupSec"));
    }

    #[test]
    fn build_service_unit_content_full() {
        let timer = UserTimer {
            name: "backup".to_string(),
            description: "Daily backup".to_string(),
            enabled: true,
            active: false,
            schedule: ScheduleKind::Calendar {
                spec: "daily".to_string(),
                persistent: true,
            },
            last_trigger: None,
            next_elapse: None,
            last_exit_code: None,
            command: "/usr/bin/backup.sh".to_string(),
            working_directory: Some("/home/user".to_string()),
            environment: vec![("BACKUP_DIR".to_string(), "/mnt/backup".to_string())],
            after: vec!["network-online.target".to_string()],
            restart: RestartPolicy::OnFailure,
            cpu_quota: Some("50%".to_string()),
            memory_limit: Some("512M".to_string()),
        };

        let content = build_service_unit_content(&timer);
        assert!(content.contains("Description=Daily backup (service)"));
        assert!(content.contains("After=network-online.target"));
        assert!(content.contains("Type=oneshot"));
        assert!(content.contains("ExecStart=/usr/bin/backup.sh"));
        assert!(content.contains("WorkingDirectory=/home/user"));
        assert!(content.contains("Environment=\"BACKUP_DIR=/mnt/backup\""));
        assert!(content.contains("Restart=on-failure"));
        assert!(content.contains("CPUQuota=50%"));
        assert!(content.contains("MemoryLimit=512M"));
    }

    #[test]
    fn build_service_unit_content_minimal() {
        let timer = UserTimer {
            name: "simple".to_string(),
            description: "Simple".to_string(),
            enabled: false,
            active: false,
            schedule: ScheduleKind::Calendar {
                spec: "daily".to_string(),
                persistent: false,
            },
            last_trigger: None,
            next_elapse: None,
            last_exit_code: None,
            command: "/bin/true".to_string(),
            working_directory: None,
            environment: vec![],
            after: vec![],
            restart: RestartPolicy::No,
            cpu_quota: None,
            memory_limit: None,
        };

        let content = build_service_unit_content(&timer);
        assert!(content.contains("ExecStart=/bin/true"));
        assert!(content.contains("Restart=no"));
        assert!(!content.contains("WorkingDirectory"));
        assert!(!content.contains("Environment"));
        assert!(!content.contains("CPUQuota"));
        assert!(!content.contains("MemoryLimit"));
        assert!(!content.contains("After="));
    }
}
