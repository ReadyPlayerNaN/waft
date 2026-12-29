//! Activity tracking daemon library.
//!
//! The plugin records which window had focus and when, plus idle and lock
//! intervals, into `~/.local/state/waft/activity.db`. Opt-in: records
//! nothing until enabled. Settings live in `~/.config/waft/activity.toml`,
//! managed via plugin actions from waft-settings.

pub mod config;
pub mod event_stream;
pub mod idle;
pub mod logind;
pub mod store;

use std::sync::{Arc, Mutex as StdMutex};

use waft_plugin::{Entity, EntityNotifier, StateLocker};
use waft_protocol::entity::activity::{ProjectEntry, ProjectList, PROJECT_CONFIG_ENTITY_TYPE};
use waft_protocol::Urn;
use waft_protocol::entity::activity::{ActivityStatus, ACTIVITY_STATUS_ENTITY_TYPE};

use crate::store::{Event, Interval, IntervalKind, Phase, State};

pub fn i18n() -> &'static waft_i18n::I18n {
    use std::sync::LazyLock;
    static I18N: LazyLock<waft_i18n::I18n> = LazyLock::new(|| {
        waft_i18n::I18n::new(&[
            ("en-US", include_str!("../locales/en-US/activity.ftl")),
            ("cs-CZ", include_str!("../locales/cs-CZ/activity.ftl")),
        ])
    });
    &I18N
}

/// The activity tracking plugin.
pub struct ActivityPlugin {
    pub state: Arc<StdMutex<State>>,
    pub persist: store::persist::Persist,
    pub idle_commands: Option<flume::Sender<idle::IdleCommand>>,
    pub logind_conn: Option<zbus::Connection>,
    pub notifier: EntityNotifier,
    /// Where `handle_action` persists settings. Tests point this at an
    /// isolated file; the default is `~/.config/waft/activity.toml`.
    pub config_path: std::path::PathBuf,
    /// Cached `[[projects]]` snapshot keyed by config mtime: entity
    /// polls happen on every ticker tick and focus event, and re-parsing
    /// the TOML each time is wasted work when nothing changed.
    projects_cache: StdMutex<Option<(std::time::SystemTime, Vec<ProjectEntry>)>>,
}

impl ActivityPlugin {
    pub fn new(
        state: Arc<StdMutex<State>>,
        persist: store::persist::Persist,
        idle_commands: Option<flume::Sender<idle::IdleCommand>>,
        logind_conn: Option<zbus::Connection>,
        notifier: EntityNotifier,
    ) -> Self {
        Self {
            state,
            persist,
            idle_commands,
            logind_conn,
            notifier,
            config_path: config::config_path()
                .unwrap_or_else(|| std::path::PathBuf::from("/nonexistent/activity.toml")),
            projects_cache: StdMutex::new(None),
        }
    }

    /// Signal the runtime to refresh entities. Returns false when stopped.
    fn notify(&self) -> bool {
        self.notifier.notify()
    }

    /// Build the status entity from the current state.
    ///
    /// The state lock is released before the persistence query runs
    /// (`today_active_seconds` takes the same mutex - std Mutex is not
    /// reentrant).
    fn status_entity(&self) -> Entity {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let (status_fields, today_active_seconds, today_work_seconds) = {
            let guard = self.state.lock_or_recover();
            let (current_app_id, current_title, current_project) = match &guard.phase {
                Phase::Active(a) => (
                    Some(a.app_id.clone()),
                    Some(a.title.clone()),
                    a.project.clone(),
                ),
                _ => (
                    guard.last_focus.as_ref().map(|w| w.app_id.clone()),
                    guard.last_focus.as_ref().map(|w| w.title.clone()),
                    guard.last_focus.as_ref().and_then(|w| w.project.clone()),
                ),
            };
            let fields = (
                guard.enabled,
                current_app_id,
                current_title,
                current_project,
                matches!(guard.phase, Phase::Idle),
                matches!(guard.phase, Phase::Locked),
                guard.idle_threshold_s,
                guard.log_titles,
                guard.retention_days,
                guard.work_apps.clone(),
            );
            drop(guard);
            (fields, self.persist.today_active_seconds(now_ms), self.persist.today_work_seconds(now_ms))
        };
        let (enabled, current_app_id, current_title, current_project, idle, locked, idle_threshold_s, log_titles, retention_days, work_apps) =
            status_fields;
        let status = ActivityStatus {
            enabled,
            current_app_id,
            current_title,
            current_project,
            idle,
            locked,
            today_active_seconds,
            today_work_seconds,
            idle_threshold_s,
            log_titles,
            retention_days,
            work_apps,
        };
        Entity::new(
            Urn::new("activity", ACTIVITY_STATUS_ENTITY_TYPE, "default"),
            ACTIVITY_STATUS_ENTITY_TYPE,
            &status,
        )
    }

    /// Snapshot of `[[projects]]` from the config. The config watch
    /// thread signals `notify()` on change so edits reach subscribers
    /// without a plugin restart. Reads are cached by mtime: entity polls
    /// happen on every ticker tick and focus event.
    pub fn project_config_entity(&self) -> Entity {
        let mut cache = self
            .projects_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let main_config = waft_config::Config::config_path();
        let mtime = main_config
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        let projects = match (&mtime, cache.as_ref()) {
            (Some(m), Some((cached_m, cached))) if cached_m == m => cached.clone(),
            _ => {
                let fresh: Vec<ProjectEntry> = waft_config::Config::load()
                    .projects
                    .iter()
                    .map(|p| ProjectEntry {
                        name: p.name.clone(),
                        workspace: p.workspace.clone(),
                        browser: p.browser.clone(),
                        env: p.env.clone(),
                    })
                    .collect();
                if let Some(m) = mtime {
                    *cache = Some((m, fresh.clone()));
                }
                fresh
            }
        };
        let list = ProjectList { projects };
        Entity::new(
            Urn::new("activity", PROJECT_CONFIG_ENTITY_TYPE, "current"),
            PROJECT_CONFIG_ENTITY_TYPE,
            &list,
        )
    }

    /// Apply a monitoring event through the state machine and persist any
    /// closed interval.
    pub fn handle_event(&self, event: Event) {
        process_event(&self.state, &self.persist, &self.notifier, event);
    }

    /// Resolve the focused window's project container, if it runs inside
    /// a `waft project` container.
    pub fn focused_project(&self) -> Option<String> {
        let guard = self.state.lock_or_recover();
        match &guard.phase {
            Phase::Active(a) => a.project.clone(),
            _ => guard.last_focus.as_ref().and_then(|w| w.project.clone()),
        }
    }

    /// Toggle tracking. Disabling closes the open interval; enabling seeds
    /// the initial phase from logind hints and the last known focus.
    pub fn set_enabled(&self, enabled: bool) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let was = self.state.lock_or_recover().enabled;
        if was == enabled {
            return;
        }
        let closed: Option<Interval> = {
            let mut guard = self.state.lock_or_recover();
            guard.enabled = enabled;
            if enabled {
                None
            } else {
                let idle_closed = |kind: IntervalKind, start_ms: i64| Interval {
                    kind,
                    start_ms,
                    end_ms: now_ms,
                    app_id: None,
                    title: None,
                    window_id: None,
                    workspace_id: None,
                    project: None,
                };
                match std::mem::take(&mut guard.phase) {
                    Phase::Active(a) => Some(Interval {
                        kind: IntervalKind::Active,
                        app_id: Some(a.app_id.clone()),
                        title: Some(a.title.clone()),
                        window_id: a.window_id.clone(),
                        workspace_id: a.workspace_id,
                        project: a.project.clone(),
                        start_ms: a.start_ms,
                        end_ms: now_ms,
                    }),
                    Phase::Idle => Some(idle_closed(IntervalKind::Idle, now_ms.saturating_sub(guard.idle_threshold_s as i64 * 1000))),
                    _ => Some(idle_closed(IntervalKind::Idle, now_ms)),
                }
            }
        };
        if let Some(interval) = closed {
            if interval.start_ms == interval.end_ms {
                self.persist.clear_current();
            } else if let Err(e) = self.persist.close_interval(&interval) {
                log::warn!("[activity] failed to persist final interval: {e}");
            }
        }
        config::save_at(&self.config_path, &self.current_config());
        if enabled {
            self.seed_initial_phase();
        }
        log::info!("[activity] tracking {}", if enabled { "enabled" } else { "disabled" });
        self.notify();
    }

    /// Open the initial interval phase from logind hints.
    fn seed_initial_phase(&self) {
        let Some(conn) = self.logind_conn.clone() else {
            return;
        };
        let state = self.state.clone();
        tokio::spawn(async move {
            let hints = logind::initial_hints(&conn).await;
            let mut guard = state.lock_or_recover();
            guard.phase = if hints.locked {
                Phase::Locked
            } else if hints.idle {
                Phase::Idle
            } else {
                Phase::None
            };
        });
    }

    fn current_config(&self) -> config::ActivityConfig {
        let guard = self.state.lock_or_recover();
        config::ActivityConfig {
            enabled: guard.enabled,
            idle_threshold_s: guard.idle_threshold_s,
            log_titles: guard.log_titles,
            retention_days: guard.retention_days,
            work_apps: guard.work_apps.clone(),
        }
    }
}

/// Process a monitoring event: state machine transition, persistence, and
/// entity refresh. Shared by the plugin and the background monitoring tasks.
pub fn process_event(
    state: &Arc<StdMutex<State>>,
    persist: &store::persist::Persist,
    notifier: &EntityNotifier,
    event: Event,
) {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let closed = {
        let mut guard = state.lock_or_recover();
        store::apply(&mut guard, event, now_ms)
    };
    if let Some(interval) = closed {
        match persist.close_interval(&interval) {
            Ok(()) => log::info!(
                "[activity] recorded {} interval {} -> {} ({})",
                interval.kind.as_str(),
                interval.start_ms,
                interval.end_ms,
                interval.app_id.as_deref().unwrap_or("-"),
            ),
            Err(e) => log::warn!("[activity] failed to persist interval transition: {e}"),
        }
    } else {
        persist.sync_current();
    }
    notifier.notify();
}

#[async_trait::async_trait]
impl waft_plugin::Plugin for ActivityPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        vec![self.status_entity(), self.project_config_entity()]
    }

    async fn handle_action(
        &self,
        _urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        match action.as_str() {
            "toggle" => {
                let current = self.state.lock_or_recover().enabled;
                self.set_enabled(!current);
            }
            "set-enabled" => {
                let enabled = params
                    .get("enabled")
                    .and_then(serde_json::Value::as_bool)
                    .ok_or_else(|| anyhow::anyhow!("missing 'enabled'"))?;
                self.set_enabled(enabled);
            }
            "set-idle-threshold" => {
                let seconds = params
                    .get("seconds")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| anyhow::anyhow!("missing 'seconds'"))?;
                let seconds = seconds.clamp(30, 3600);
                {
                    let mut guard = self.state.lock_or_recover();
                    guard.idle_threshold_s = seconds;
                }
                config::save_at(&self.config_path, &self.current_config());
                if let Some(tx) = &self.idle_commands {
                    let _ = tx.send(idle::IdleCommand::SetThreshold(seconds));
                }
                log::info!("[activity] idle threshold set to {seconds}s");
            }
            "set-log-titles" => {
                let log_titles = params
                    .get("log_titles")
                    .and_then(serde_json::Value::as_bool)
                    .ok_or_else(|| anyhow::anyhow!("missing 'log_titles'"))?;
                {
                    let mut guard = self.state.lock_or_recover();
                    guard.log_titles = log_titles;
                }
                if !log_titles {
                    self.persist.sync_current();
                }
                config::save_at(&self.config_path, &self.current_config());
                log::info!("[activity] log_titles set to {log_titles}");
            }
            "add-work-app" => {
                let app_id = params
                    .get("app_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("missing 'app_id'"))?
                    .to_string();
                let mut guard = self.state.lock_or_recover();
                if !guard.work_apps.iter().any(|w| w == &app_id) {
                    guard.work_apps.push(app_id.clone());
                }
                log::info!("[activity] work app added: {app_id}");
            }
            "remove-work-app" => {
                let app_id = params
                    .get("app_id")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("missing 'app_id'"))?;
                let mut guard = self.state.lock_or_recover();
                guard.work_apps.retain(|w| w != app_id);
                log::info!("[activity] work app removed: {app_id}");
            }
            "set-retention-days" => {
                let days = params
                    .get("days")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| anyhow::anyhow!("missing 'days'"))?;
                let days = days.clamp(1, 3650);
                {
                    let mut guard = self.state.lock_or_recover();
                    guard.retention_days = days;
                }
                config::save_at(&self.config_path, &self.current_config());
                let now_ms = chrono::Utc::now().timestamp_millis();
                let removed = self.persist.prune(days, now_ms);
                log::info!("[activity] retention set to {days}d, pruned {removed} rows");
            }
            other => anyhow::bail!("[activity] unknown action: {other}"),
        }
        self.notify();
        Ok(serde_json::Value::Null)
    }

    fn can_stop(&self) -> bool {
        // Can stop gracefully when not recording; the settings page will
        // respawn the plugin on demand via its entity subscription.
        !self.state.lock_or_recover().enabled
    }
}

/// Project container attribution: find the `waft-proj-<name>.slice`
/// component in a cgroup path (v2 unified hierarchy). `None` = the
/// process does not run inside a project container.
pub fn resolve_project_from_cgroup(cgroup: &str) -> Option<String> {
    cgroup.split('/').find_map(|component| {
        let name = component
            .strip_prefix("waft-proj-")
            .and_then(|rest| rest.strip_suffix(".slice"))?;
        (!name.is_empty()).then(|| name.to_string())
    })
}

/// Resolve the project from a process id via its `/proc/<pid>/cgroup`.
pub fn project_for_pid(pid: i64) -> Option<String> {
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    resolve_project_from_cgroup(&cgroup)
}

#[cfg(test)]
mod project_attribution_tests {
    use super::resolve_project_from_cgroup;

    #[test]
    fn parses_project_slice_from_cgroup_path() {
        let cgroup = "0::/user.slice/user-1000.slice/user@1000.service/waft.slice/waft-proj-demo.slice/run-p1-i2.scope";
        assert_eq!(resolve_project_from_cgroup(cgroup).as_deref(), Some("demo"));
    }

    #[test]
    fn no_project_without_slice() {
        assert_eq!(resolve_project_from_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-firefox.scope"), None);
        assert_eq!(resolve_project_from_cgroup(""), None);
    }

    #[test]
    fn ignores_unrelated_and_unnamed_slices() {
        assert_eq!(
            resolve_project_from_cgroup("0::/waft-proj.slice/x"),
            None,
            "unnamed project slice carries no project"
        );
        assert_eq!(
            resolve_project_from_cgroup("0::/user-waft-proj-evil.slice/x"),
            None,
            "component must start exactly with the prefix"
        );
        assert_eq!(
            resolve_project_from_cgroup("0::/waft-proj-demo.service/x"),
            None,
            "must end with .slice"
        );
    }
}
