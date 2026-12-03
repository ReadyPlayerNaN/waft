//! User timer enumeration and unit-file management: scanning timers through
//! systemd1 on the session bus, reading unit content, validating calendar
//! specs, writing timer/service unit pairs, and the `systemctl --user`
//! command helpers.

use anyhow::{Context, Result};
use waft_plugin::dbus_proxy::DbusService;
use waft_protocol::entity::session::{RestartPolicy, ScheduleKind, UserTimer};
use zbus::Connection;

use crate::units::*;
use crate::{SYSTEMD1_DESTINATION, SYSTEMD1_MANAGER_INTERFACE, SYSTEMD1_MANAGER_PATH};

/// Enumerate all user timer units via D-Bus ListUnits and build `UserTimer` entities.
///
/// Uses systemd's D-Bus API instead of reading `~/.config/systemd/user/` directly,
/// so transient timers (in /run/user/) and system-user timers are all included.
pub async fn scan_user_timers(conn: &Connection) -> Result<Vec<(String, UserTimer)>> {
    let manager = DbusService::new(
        conn,
        SYSTEMD1_DESTINATION,
        SYSTEMD1_MANAGER_PATH,
        SYSTEMD1_MANAGER_INTERFACE,
    );

    // ListUnits returns an array of (name, description, load_state, active_state,
    // sub_state, following, object_path, job_id, job_type, job_object_path).
    type UnitRow = (
        String,
        String,
        String,
        String,
        String,
        String,
        zbus::zvariant::OwnedObjectPath,
        u32,
        String,
        zbus::zvariant::OwnedObjectPath,
    );
    let units: Vec<UnitRow> = manager.call("ListUnits", &()).await?;

    let mut timers = Vec::new();

    for (
        unit_name,
        description,
        _load,
        active_state,
        _sub,
        _following,
        _obj,
        _job_id,
        _job_type,
        _job_obj,
    ) in units
    {
        let name = match unit_name.strip_suffix(".timer") {
            Some(n) => n.to_string(),
            None => continue,
        };

        let active = active_state == "active";

        // Enabled state
        let enabled = {
            manager
                .try_call::<_, String>("GetUnitFileState", &(unit_name.as_str(),))
                .await
                .map(|s| unit_file_state_to_enabled(&s))
                .unwrap_or(false)
        };

        // Get unit object path to read FragmentPath and timer properties
        let timer_path: Option<zbus::zvariant::OwnedObjectPath> =
            manager.try_call("GetUnit", &(unit_name.as_str(),)).await;

        let (last_trigger, next_elapse, fragment_path) = match timer_path {
            Some(path) => {
                let fragment_path = if let Ok(unit_proxy) = zbus::Proxy::new(
                    conn,
                    SYSTEMD1_DESTINATION,
                    path.as_str(),
                    "org.freedesktop.systemd1.Unit",
                )
                .await
                {
                    unit_proxy
                        .get_property::<String>("FragmentPath")
                        .await
                        .ok()
                        .filter(|s| !s.is_empty())
                } else {
                    None
                };

                let (last_trigger, next_elapse) = if let Ok(timer_iface) = zbus::Proxy::new(
                    conn,
                    SYSTEMD1_DESTINATION,
                    path.as_str(),
                    "org.freedesktop.systemd1.Timer",
                )
                .await
                {
                    let last = timer_iface
                        .get_property::<u64>("LastTriggerUSec")
                        .await
                        .ok()
                        .and_then(|u| {
                            if u == 0 {
                                None
                            } else {
                                Some((u / 1_000_000) as i64)
                            }
                        });
                    let next = timer_iface
                        .get_property::<u64>("NextElapseUSecRealtime")
                        .await
                        .ok()
                        .and_then(|u| {
                            if u == 0 {
                                None
                            } else {
                                Some((u / 1_000_000) as i64)
                            }
                        });
                    (last, next)
                } else {
                    (None, None)
                };

                (last_trigger, next_elapse, fragment_path)
            }
            None => (None, None, None),
        };

        // Read unit file content for schedule/service config
        let (
            schedule,
            command,
            working_directory,
            environment,
            after,
            restart,
            cpu_quota,
            memory_limit,
        ) = if let Some(ref fp) = fragment_path {
            read_timer_unit_content(fp, &name).await
        } else {
            (
                ScheduleKind::Calendar {
                    spec: String::new(),
                    persistent: false,
                },
                String::new(),
                None,
                Vec::new(),
                Vec::new(),
                RestartPolicy::No,
                None,
                None,
            )
        };

        // Get last exit code from paired service
        let last_exit_code = {
            let svc_unit = format!("{name}.service");
            let svc_path: Option<zbus::zvariant::OwnedObjectPath> =
                manager.try_call("GetUnit", &(svc_unit.as_str(),)).await;
            match svc_path {
                Some(p) => match zbus::Proxy::new(
                    conn,
                    SYSTEMD1_DESTINATION,
                    p.as_str(),
                    "org.freedesktop.systemd1.Service",
                )
                .await
                {
                    Ok(proxy) => proxy.get_property::<i32>("ExecMainStatus").await.ok(),
                    Err(_) => None,
                },
                None => None,
            }
        };

        timers.push((
            name.clone(),
            UserTimer {
                name,
                description,
                enabled,
                active,
                schedule,
                last_trigger,
                next_elapse,
                last_exit_code,
                command,
                working_directory,
                environment,
                after,
                restart,
                cpu_quota,
                memory_limit,
            },
        ));
    }

    Ok(timers)
}

/// Read schedule and service configuration from a timer's unit file and its paired .service.
pub async fn read_timer_unit_content(
    fragment_path: &str,
    name: &str,
) -> (
    ScheduleKind,
    String,
    Option<String>,
    Vec<(String, String)>,
    Vec<String>,
    RestartPolicy,
    Option<String>,
    Option<String>,
) {
    let empty = || {
        (
            ScheduleKind::Calendar {
                spec: String::new(),
                persistent: false,
            },
            String::new(),
            None,
            Vec::new(),
            Vec::new(),
            RestartPolicy::No,
            None,
            None,
        )
    };

    let timer_content = match tokio::fs::read_to_string(fragment_path).await {
        Ok(c) => c,
        Err(e) => {
            log::debug!("[systemd] Failed to read {fragment_path}: {e}");
            return empty();
        }
    };

    let timer_sections = parse_unit_file(&timer_content);
    let schedule = parse_schedule(&timer_sections);

    // Paired .service file lives in the same directory as the .timer file
    let service_path = std::path::Path::new(fragment_path)
        .parent()
        .map(|p| p.join(format!("{name}.service")));

    let (command, working_directory, environment, after, restart, cpu_quota, memory_limit) =
        match service_path {
            Some(sp) => match tokio::fs::read_to_string(&sp).await {
                Ok(content) => {
                    let s = parse_unit_file(&content);
                    (
                        section_get(&s, "Service", "ExecStart")
                            .unwrap_or("")
                            .to_string(),
                        section_get(&s, "Service", "WorkingDirectory")
                            .map(std::string::ToString::to_string),
                        parse_environment(&section_get_all(&s, "Service", "Environment")),
                        section_get_all(&s, "Unit", "After")
                            .iter()
                            .flat_map(|v| v.split_whitespace())
                            .map(std::string::ToString::to_string)
                            .collect(),
                        section_get(&s, "Service", "Restart")
                            .map(parse_restart_policy)
                            .unwrap_or(RestartPolicy::No),
                        section_get(&s, "Service", "CPUQuota")
                            .map(std::string::ToString::to_string),
                        section_get(&s, "Service", "MemoryLimit")
                            .map(std::string::ToString::to_string),
                    )
                }
                Err(_) => (
                    String::new(),
                    None,
                    Vec::new(),
                    Vec::new(),
                    RestartPolicy::No,
                    None,
                    None,
                ),
            },
            None => (
                String::new(),
                None,
                Vec::new(),
                Vec::new(),
                RestartPolicy::No,
                None,
                None,
            ),
        };

    (
        schedule,
        command,
        working_directory,
        environment,
        after,
        restart,
        cpu_quota,
        memory_limit,
    )
}

/// Query D-Bus for a timer's runtime state: active, enabled, last trigger, next elapse, exit code.
pub async fn query_timer_dbus_state(
    conn: &Connection,
    name: &str,
    timer_unit: &str,
) -> (bool, bool, Option<i64>, Option<i64>, Option<i32>) {
    let manager = DbusService::new(
        conn,
        SYSTEMD1_DESTINATION,
        SYSTEMD1_MANAGER_PATH,
        SYSTEMD1_MANAGER_INTERFACE,
    );

    // Check enabled state
    let enabled = manager
        .try_call::<_, String>("GetUnitFileState", &(timer_unit,))
        .await
        .map(|s| unit_file_state_to_enabled(&s))
        .unwrap_or(false);

    // Get timer unit object path
    let timer_path: Option<zbus::zvariant::OwnedObjectPath> =
        manager.try_call("GetUnit", &(timer_unit,)).await;

    let (active, last_trigger, next_elapse) = match timer_path {
        Some(path) => {
            let Ok(timer_proxy) = zbus::Proxy::new(
                conn,
                SYSTEMD1_DESTINATION,
                path.as_str(),
                "org.freedesktop.systemd1.Unit",
            )
            .await
            else {
                return (false, enabled, None, None, None);
            };

            let active_state: String = timer_proxy
                .get_property("ActiveState")
                .await
                .unwrap_or_else(|_| "inactive".to_string());
            let active = active_state == "active";

            // Read timer-specific properties from the Timer interface
            let Ok(timer_iface_proxy) = zbus::Proxy::new(
                conn,
                SYSTEMD1_DESTINATION,
                path.as_str(),
                "org.freedesktop.systemd1.Timer",
            )
            .await
            else {
                return (active, enabled, None, None, None);
            };

            let last_trigger = timer_iface_proxy
                .get_property::<u64>("LastTriggerUSec")
                .await
                .ok()
                .and_then(|usec| {
                    if usec == 0 {
                        None
                    } else {
                        Some((usec / 1_000_000) as i64)
                    }
                });

            let next_elapse = timer_iface_proxy
                .get_property::<u64>("NextElapseUSecRealtime")
                .await
                .ok()
                .and_then(|usec| {
                    if usec == 0 {
                        None
                    } else {
                        Some((usec / 1_000_000) as i64)
                    }
                });

            (active, last_trigger, next_elapse)
        }
        None => (false, None, None),
    };

    // Get the service's last exit code
    let service_unit = format!("{name}.service");
    let svc_path: Option<zbus::zvariant::OwnedObjectPath> =
        manager.try_call("GetUnit", &(&service_unit,)).await;
    let last_exit_code = match svc_path {
        Some(svc_path) => {
            match zbus::Proxy::new(
                conn,
                SYSTEMD1_DESTINATION,
                svc_path.as_str(),
                "org.freedesktop.systemd1.Service",
            )
            .await
            {
                Ok(p) => p.get_property::<i32>("ExecMainStatus").await.ok(),
                Err(_) => None,
            }
        }
        None => None,
    };

    (active, enabled, last_trigger, next_elapse, last_exit_code)
}

/// Write timer and service unit files to `~/.config/systemd/user/`.
/// Validate an OnCalendar= expression using `systemd-analyze calendar`.
///
/// Returns `Ok(())` if valid, `Err(...)` with systemd's error message if not.
pub async fn validate_calendar_spec(spec: &str) -> Result<()> {
    let output = tokio::process::Command::new("systemd-analyze")
        .args(["calendar", spec])
        .output()
        .await
        .context("Failed to run systemd-analyze calendar")?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        Err(anyhow::anyhow!(
            "Invalid OnCalendar expression {spec:?}: {msg}"
        ))
    }
}

pub async fn write_timer_unit_files(name: &str, timer: &UserTimer) -> Result<()> {
    // Validate calendar spec before touching the filesystem
    if let waft_protocol::entity::session::ScheduleKind::Calendar { ref spec, .. } = timer.schedule
    {
        validate_calendar_spec(spec).await?;
    }

    let unit_dir = user_unit_dir().context("Cannot determine config directory")?;
    tokio::fs::create_dir_all(&unit_dir)
        .await
        .with_context(|| format!("Failed to create {}", unit_dir.display()))?;

    // Write .timer file
    let timer_content = build_timer_unit_content(timer);
    let timer_path = unit_dir.join(format!("{name}.timer"));
    tokio::fs::write(&timer_path, &timer_content)
        .await
        .with_context(|| format!("Failed to write {}", timer_path.display()))?;

    // Write .service file
    let service_content = build_service_unit_content(timer);
    let service_path = unit_dir.join(format!("{name}.service"));
    tokio::fs::write(&service_path, &service_content)
        .await
        .with_context(|| format!("Failed to write {}", service_path.display()))?;

    // Reload systemd
    daemon_reload().await?;

    Ok(())
}

/// Build the content of a .timer unit file.
pub fn build_timer_unit_content(timer: &UserTimer) -> String {
    let mut content = format!("[Unit]\nDescription={}\n\n[Timer]\n", timer.description);

    match &timer.schedule {
        ScheduleKind::Calendar { spec, persistent } => {
            content.push_str(&format!("OnCalendar={spec}\n"));
            content.push_str(&format!(
                "Persistent={}\n",
                if *persistent { "true" } else { "false" }
            ));
        }
        ScheduleKind::Relative {
            on_boot_sec,
            on_startup_sec,
            on_unit_active_sec,
        } => {
            if let Some(secs) = on_boot_sec {
                content.push_str(&format!("OnBootSec={secs}s\n"));
            }
            if let Some(secs) = on_startup_sec {
                content.push_str(&format!("OnStartupSec={secs}s\n"));
            }
            if let Some(secs) = on_unit_active_sec {
                content.push_str(&format!("OnUnitActiveSec={secs}s\n"));
            }
        }
    }

    content.push_str("\n[Install]\nWantedBy=timers.target\n");
    content
}

/// Build the content of a .service unit file.
pub fn build_service_unit_content(timer: &UserTimer) -> String {
    let mut content = format!("[Unit]\nDescription={} (service)\n", timer.description);

    if !timer.after.is_empty() {
        content.push_str(&format!("After={}\n", timer.after.join(" ")));
    }

    content.push_str(&format!(
        "\n[Service]\nType=oneshot\nExecStart={}\n",
        timer.command
    ));

    if let Some(dir) = &timer.working_directory {
        content.push_str(&format!("WorkingDirectory={dir}\n"));
    }

    for (key, val) in &timer.environment {
        content.push_str(&format!("Environment=\"{key}={val}\"\n"));
    }

    let restart_str = match timer.restart {
        RestartPolicy::No => "no",
        RestartPolicy::OnFailure => "on-failure",
        RestartPolicy::Always => "always",
    };
    content.push_str(&format!("Restart={restart_str}\n"));

    if let Some(quota) = &timer.cpu_quota {
        content.push_str(&format!("CPUQuota={quota}\n"));
    }
    if let Some(limit) = &timer.memory_limit {
        content.push_str(&format!("MemoryLimit={limit}\n"));
    }

    content
}

/// Run `systemctl --user daemon-reload`.
pub async fn daemon_reload() -> Result<()> {
    let status = tokio::process::Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status()
        .await
        .context("Failed to run systemctl --user daemon-reload")?;

    if !status.success() {
        anyhow::bail!("systemctl --user daemon-reload failed with {status}");
    }
    Ok(())
}

/// Run a systemctl --user command (enable/disable/start/stop) on a unit.
pub async fn systemctl_user(action: &str, unit: &str) -> Result<()> {
    let status = tokio::process::Command::new("systemctl")
        .args(["--user", action, unit])
        .status()
        .await
        .with_context(|| format!("Failed to run systemctl --user {action} {unit}"))?;

    if !status.success() {
        anyhow::bail!("systemctl --user {action} {unit} failed with {status}");
    }
    Ok(())
}

