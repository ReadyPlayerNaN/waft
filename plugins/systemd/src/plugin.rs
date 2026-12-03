//! The systemd plugin: session entity (stateless), user-service entities
//! (stateful), user-timer entities (stateful). Actions dispatch D-Bus calls
//! to login1 (system bus) and systemd1 (session bus); services and timers
//! are monitored via D-Bus signals and an inotify watch on the user unit
//! directory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::{Context, Result};
use futures_util::StreamExt;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::task::JoinHandle;
use waft_plugin::dbus_proxy::DbusService;
use waft_plugin::*;
use waft_protocol::entity::session::{UserService, UserTimer};
use zbus::Connection;
use zbus::zvariant::OwnedValue;

use crate::timers::*;
use crate::units::*;
use crate::{
    IFACE_PROPERTIES, LOGIN1_DESTINATION, LOGIN1_MANAGER_INTERFACE, LOGIN1_MANAGER_PATH,
    LOGIN1_SESSION_INTERFACE, SYSTEMD1_DESTINATION, SYSTEMD1_MANAGER_INTERFACE,
    SYSTEMD1_MANAGER_PATH, UnitTuple,
};

/// Resolve the current session's D-Bus object path.
///
/// Checks `XDG_SESSION_ID` environment variable and falls back to `/session/auto`.
fn get_session_path() -> String {
    if let Ok(session_id) = std::env::var("XDG_SESSION_ID") {
        format!("/org/freedesktop/login1/session/{session_id}")
    } else {
        "/org/freedesktop/login1/session/auto".to_string()
    }
}

/// Get the current user's login name from the environment.
fn get_user_name() -> Option<String> {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
}

/// Get the current display from the environment.
fn get_screen_name() -> Option<String> {
    std::env::var("WAYLAND_DISPLAY")
        .or_else(|_| std::env::var("DISPLAY"))
        .ok()
}

/// Systemd plugin.
///
/// Provides session entity (stateless), user service entities (stateful),
/// and user timer entities (stateful).
/// Actions dispatch D-Bus calls to login1 (system bus) and systemd1 (session bus).
pub struct SystemdPlugin {
    system_conn: Connection,
    session_conn: Connection,
    session_path: String,
    user_name: Option<String>,
    screen_name: Option<String>,
    services: Arc<StdMutex<HashMap<String, UserService>>>,
    timers: Arc<StdMutex<HashMap<String, UserTimer>>>,
    monitors: Arc<tokio::sync::Mutex<MonitorState>>,
    notifier: EntityNotifier,
}

#[derive(Default)]
struct MonitorState {
    user_service_subscribers: usize,
    user_timer_subscribers: usize,
    service_monitor_task: Option<JoinHandle<()>>,
    timer_signal_task: Option<JoinHandle<()>>,
    timer_file_watch_task: Option<JoinHandle<()>>,
}

impl SystemdPlugin {
    pub async fn new(notifier: EntityNotifier) -> Result<Self> {
        let system_conn = Connection::system()
            .await
            .context("Failed to connect to system D-Bus")?;

        let session_conn = Connection::session()
            .await
            .context("Failed to connect to session D-Bus")?;

        let session_path = get_session_path();
        log::info!("[systemd] Using session path: {session_path}");

        let services = Arc::new(StdMutex::new(HashMap::new()));
        let timers = Arc::new(StdMutex::new(HashMap::new()));

        Ok(Self {
            system_conn,
            session_conn,
            session_path,
            user_name: get_user_name(),
            screen_name: get_screen_name(),
            services,
            timers,
            monitors: Arc::new(tokio::sync::Mutex::new(MonitorState::default())),
            notifier,
        })
    }

    /// D-Bus handle for the systemd1 Manager interface on the session bus.
    fn systemd1_manager(&self) -> DbusService<'_> {
        DbusService::new(
            &self.session_conn,
            SYSTEMD1_DESTINATION,
            SYSTEMD1_MANAGER_PATH,
            SYSTEMD1_MANAGER_INTERFACE,
        )
    }

    /// D-Bus handle for the login1 Manager interface on the system bus.
    fn login1_manager(&self) -> DbusService<'_> {
        DbusService::new(
            &self.system_conn,
            LOGIN1_DESTINATION,
            LOGIN1_MANAGER_PATH,
            LOGIN1_MANAGER_INTERFACE,
        )
    }

    /// Load user services from systemd1 on the session bus.
    async fn load_services(&self) {
        let mut new_services: HashMap<String, UserService> = HashMap::new();

        match self.list_services().await {
            Ok(svc_list) => {
                for svc in svc_list {
                    new_services.insert(unit_to_urn_id(&svc.unit), svc);
                }
            }
            Err(e) => {
                log::warn!("[systemd] Failed to list user services: {e}");
            }
        }

        // Discover additional enabled/disabled unit files not currently loaded
        match self.list_unit_files().await {
            Ok(unit_files) => {
                let mut added = 0usize;
                for (unit_name, file_state) in unit_files {
                    let urn_id = unit_to_urn_id(&unit_name);
                    if new_services.contains_key(&urn_id) {
                        continue;
                    }
                    new_services.insert(
                        urn_id,
                        UserService {
                            unit: unit_name,
                            description: String::new(),
                            active_state: "inactive".to_string(),
                            sub_state: "dead".to_string(),
                            enabled: unit_file_state_to_enabled(&file_state),
                        },
                    );
                    added += 1;
                }
                if added > 0 {
                    log::info!("[systemd] Discovered {added} additional unit files");
                }
            }
            Err(e) => {
                log::warn!(
                    "[systemd] Failed to list unit files (continuing with loaded services only): {e}"
                );
            }
        }

        let loaded = new_services.len();
        *self.services.lock_or_recover() = new_services;
        log::info!("[systemd] Loaded {loaded} user services");
    }

    /// List loaded .service units from the user systemd instance.
    async fn list_services(&self) -> Result<Vec<UserService>> {
        let manager = self.systemd1_manager();

        // ListUnitsByPatterns(states: as, patterns: as) -> a(ssssssouso)
        let units: Vec<UnitTuple> = manager
            .call(
                "ListUnitsByPatterns",
                &(vec!["loaded"] as Vec<&str>, vec!["*.service"] as Vec<&str>),
            )
            .await?;

        let mut services = Vec::with_capacity(units.len());
        for (name, description, _load_state, active_state, sub_state, _, _, _, _, _) in &units {
            let enabled = self.get_unit_file_state(name).await;
            services.push(UserService {
                unit: name.clone(),
                description: description.clone(),
                active_state: active_state.clone(),
                enabled,
                sub_state: sub_state.clone(),
            });
        }

        Ok(services)
    }

    /// Get the UnitFileState for a unit and convert to bool.
    async fn get_unit_file_state(&self, unit: &str) -> bool {
        self.systemd1_manager()
            .try_call::<_, String>("GetUnitFileState", &(unit,))
            .await
            .map(|s| unit_file_state_to_enabled(&s))
            .unwrap_or(false)
    }

    /// List unit files matching `*.service` from the user systemd instance.
    /// Calls `ListUnitFilesByPatterns([], ["*.service"])` which returns `a(ss)` pairs
    /// of (unit_file_path, state). Extracts unit name from file path basename.
    /// Filters out template units (names containing `@`).
    async fn list_unit_files(&self) -> Result<Vec<(String, String)>> {
        let files: Vec<(String, String)> = self
            .systemd1_manager()
            .call(
                "ListUnitFilesByPatterns",
                &(Vec::<&str>::new(), vec!["*.service"] as Vec<&str>),
            )
            .await?;

        let mut result = Vec::with_capacity(files.len());
        for (file_path, state) in files {
            let basename = file_path.rsplit('/').next().unwrap_or(&file_path);
            // Filter out template units
            if basename.contains('@') {
                continue;
            }
            result.push((basename.to_string(), state));
        }

        Ok(result)
    }

    /// Refresh a single service's state and update the services map.
    /// Returns true if the service state changed.
    async fn refresh_service(&self, unit: &str) -> bool {
        let manager = self.systemd1_manager();

        // GetUnit returns the object path for the unit
        let unit_path: Option<zbus::zvariant::OwnedObjectPath> =
            manager.try_call("GetUnit", &(unit,)).await;

        let Some(unit_path) = unit_path else {
            // Unit unloaded -- update in-place to inactive/dead, preserve identity
            let enabled = self.get_unit_file_state(unit).await;
            let mut services = self.services.lock_or_recover();
            let urn_id = unit_to_urn_id(unit);
            if let Some(svc) = services.get_mut(&urn_id) {
                let was_different = svc.active_state != "inactive"
                    || svc.sub_state != "dead"
                    || svc.enabled != enabled;
                svc.active_state = "inactive".to_string();
                svc.sub_state = "dead".to_string();
                svc.enabled = enabled;
                return was_different;
            }
            return false;
        };

        // Read properties from the unit object (uses get_property which needs zbus::Proxy)
        let (active_state, sub_state, description) = match zbus::Proxy::new(
            &self.session_conn,
            SYSTEMD1_DESTINATION,
            unit_path.as_str(),
            "org.freedesktop.systemd1.Unit",
        )
        .await
        {
            Ok(p) => {
                let active_state = p
                    .get_property::<String>("ActiveState")
                    .await
                    .unwrap_or_else(|_| "unknown".to_string());
                let sub_state = p
                    .get_property::<String>("SubState")
                    .await
                    .unwrap_or_else(|_| "unknown".to_string());
                let description = p
                    .get_property::<String>("Description")
                    .await
                    .unwrap_or_default();
                (active_state, sub_state, description)
            }
            Err(_) => ("unknown".to_string(), "unknown".to_string(), String::new()),
        };
        let enabled = self.get_unit_file_state(unit).await;

        let urn_id = unit_to_urn_id(unit);
        let new_svc = UserService {
            unit: unit.to_string(),
            description,
            active_state,
            enabled,
            sub_state,
        };

        let mut services = self.services.lock_or_recover();

        let changed = services.get(&urn_id) != Some(&new_svc);
        services.insert(urn_id, new_svc);
        changed
    }

    /// Call a method on the login1 session interface (no arguments).
    async fn call_session_method(&self, method: &str) -> Result<()> {
        let session = DbusService::new(
            &self.system_conn,
            LOGIN1_DESTINATION,
            self.session_path.as_str(),
            LOGIN1_SESSION_INTERFACE,
        );
        let _: () = session.call(method, &()).await?;
        log::info!("[systemd] Session.{method}() executed");
        Ok(())
    }

    /// Call a method on the login1 manager interface with an `interactive: bool` argument.
    async fn call_login1_manager_method(&self, method: &str, interactive: bool) -> Result<()> {
        let _: () = self.login1_manager().call(method, &(interactive,)).await?;
        log::info!("[systemd] Manager.{method}(interactive={interactive}) executed");
        Ok(())
    }

    /// Load user timers from `~/.config/systemd/user/*.timer` and query D-Bus for status.
    async fn load_timers(&self) {
        match scan_user_timers(&self.session_conn).await {
            Ok(timer_list) => {
                let loaded = timer_list.len();
                *self.timers.lock_or_recover() = timer_list.into_iter().collect();
                log::info!("[systemd] Loaded {loaded} user timers");
            }
            Err(e) => {
                log::warn!("[systemd] Failed to scan user timers: {e}");
            }
        }
    }

    async fn start_service_monitoring(&self) {
        self.load_services().await;

        let mut monitors = self.monitors.lock().await;
        if monitors.service_monitor_task.is_none() {
            let conn = self.session_conn.clone();
            let services = self.services.clone();
            let notifier = self.notifier.clone();
            monitors.service_monitor_task = Some(tokio::spawn(async move {
                if let Err(e) = monitor_service_signals(conn, services, notifier).await {
                    log::warn!("[systemd] user-service monitor stopped: {e}");
                }
            }));
        }
    }

    async fn stop_service_monitoring(&self) {
        let mut monitors = self.monitors.lock().await;
        if let Some(task) = monitors.service_monitor_task.take() {
            task.abort();
        }
        drop(monitors);

        self.services.lock_or_recover().clear();
        self.notifier.notify();
    }

    async fn start_timer_monitoring(&self) {
        self.load_timers().await;

        let mut monitors = self.monitors.lock().await;
        if monitors.timer_signal_task.is_none() {
            let conn = self.session_conn.clone();
            let timers = self.timers.clone();
            let notifier = self.notifier.clone();
            monitors.timer_signal_task = Some(tokio::spawn(async move {
                if let Err(e) = monitor_timer_signals(conn, timers, notifier).await {
                    log::warn!("[systemd] user-timer signal monitor stopped: {e}");
                }
            }));
        }
        if monitors.timer_file_watch_task.is_none() {
            let conn = self.session_conn.clone();
            let timers = self.timers.clone();
            let notifier = self.notifier.clone();
            monitors.timer_file_watch_task = Some(tokio::spawn(async move {
                if let Err(e) = watch_timer_unit_dir(conn, timers, notifier).await {
                    log::warn!("[systemd] user-timer file watcher stopped: {e}");
                }
            }));
        }
    }

    async fn stop_timer_monitoring(&self) {
        let mut monitors = self.monitors.lock().await;
        if let Some(task) = monitors.timer_signal_task.take() {
            task.abort();
        }
        if let Some(task) = monitors.timer_file_watch_task.take() {
            task.abort();
        }
        drop(monitors);

        self.timers.lock_or_recover().clear();
        self.notifier.notify();
    }
}

#[async_trait::async_trait]
impl Plugin for SystemdPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        let session = entity::session::Session {
            user_name: self.user_name.clone(),
            screen_name: self.screen_name.clone(),
        };

        let mut entities = vec![Entity::new(
            Urn::new("systemd", entity::session::SESSION_ENTITY_TYPE, "default"),
            entity::session::SESSION_ENTITY_TYPE,
            &session,
        )];

        let services = self.services.lock_or_recover();

        for (urn_id, svc) in services.iter() {
            entities.push(Entity::new(
                Urn::new("systemd", entity::session::USER_SERVICE_ENTITY_TYPE, urn_id),
                entity::session::USER_SERVICE_ENTITY_TYPE,
                svc,
            ));
        }

        let timers = self.timers.lock_or_recover();

        for (urn_id, timer) in timers.iter() {
            entities.push(Entity::new(
                Urn::new("systemd", entity::session::USER_TIMER_ENTITY_TYPE, urn_id),
                entity::session::USER_TIMER_ENTITY_TYPE,
                timer,
            ));
        }

        entities
    }

    async fn handle_action(
        &self,
        urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        let entity_type = urn.entity_type();

        if entity_type == entity::session::SESSION_ENTITY_TYPE {
            match action.as_str() {
                "lock" => self.call_session_method("Lock").await?,
                "logout" => self.call_session_method("Terminate").await?,
                "reboot" => self.call_login1_manager_method("Reboot", true).await?,
                "shutdown" => self.call_login1_manager_method("PowerOff", true).await?,
                "suspend" => self.call_login1_manager_method("Suspend", true).await?,
                other => log::warn!("[systemd] Unknown session action: {other}"),
            }
        } else if entity_type == entity::session::USER_SERVICE_ENTITY_TYPE {
            let unit = urn_id_to_unit(urn.id());
            let manager = self.systemd1_manager();

            match action.as_str() {
                "start" => {
                    let _: zbus::zvariant::OwnedObjectPath =
                        manager.call("StartUnit", &(&unit, "replace")).await?;
                    log::info!("[systemd] Started {unit}");
                }
                "stop" => {
                    let _: zbus::zvariant::OwnedObjectPath =
                        manager.call("StopUnit", &(&unit, "replace")).await?;
                    log::info!("[systemd] Stopped {unit}");
                }
                "enable" => {
                    let _: (bool, Vec<(String, String, String)>) = manager
                        .call("EnableUnitFiles", &(vec![&unit as &str], false, true))
                        .await?;
                    log::info!("[systemd] Enabled {unit}");
                }
                "disable" => {
                    let _: Vec<(String, String, String)> = manager
                        .call("DisableUnitFiles", &(vec![&unit as &str], false))
                        .await?;
                    log::info!("[systemd] Disabled {unit}");
                }
                other => log::warn!("[systemd] Unknown user-service action: {other}"),
            }

            // Refresh this service's state after the action
            self.refresh_service(&unit).await;
        } else if entity_type == entity::session::USER_TIMER_ENTITY_TYPE {
            let name = urn.id().to_string();
            let timer_unit = format!("{name}.timer");
            let service_unit = format!("{name}.service");

            match action.as_str() {
                "enable" => {
                    systemctl_user("enable", &timer_unit).await?;
                    log::info!("[systemd] Enabled timer {timer_unit}");
                }
                "disable" => {
                    systemctl_user("disable", &timer_unit).await?;
                    log::info!("[systemd] Disabled timer {timer_unit}");
                }
                "start" => {
                    // Use --no-block so systemctl returns immediately after submitting the
                    // job to systemd. Without this, systemctl blocks until the oneshot
                    // service process exits, which causes the 5-second action timeout to
                    // fire even on successful runs. The last_exit_code is picked up on the
                    // next D-Bus state refresh cycle.
                    let status = tokio::process::Command::new("systemctl")
                        .args(["--user", "--no-block", "start", &service_unit])
                        .status()
                        .await
                        .with_context(|| {
                            format!(
                                "Failed to run systemctl --user --no-block start {service_unit}"
                            )
                        })?;
                    if !status.success() {
                        return Err(anyhow::anyhow!(
                            "systemctl --user --no-block start {service_unit} failed with {status}"
                        ));
                    }
                    log::info!("[systemd] Started service {service_unit} (no-block)");
                }
                "stop" => {
                    systemctl_user("stop", &service_unit).await?;
                    log::info!("[systemd] Stopped service {service_unit}");
                }
                "delete" => {
                    // Stop and disable first, ignoring errors
                    let _ = systemctl_user("stop", &service_unit).await;
                    let _ = systemctl_user("stop", &timer_unit).await;
                    let _ = systemctl_user("disable", &timer_unit).await;

                    // Remove unit files
                    if let Some(unit_dir) = user_unit_dir() {
                        let timer_path = unit_dir.join(&timer_unit);
                        let service_path = unit_dir.join(&service_unit);
                        if timer_path.exists() {
                            tokio::fs::remove_file(&timer_path).await?;
                        }
                        if service_path.exists() {
                            tokio::fs::remove_file(&service_path).await?;
                        }
                    }

                    daemon_reload().await?;

                    // Remove from state
                    self.timers.lock_or_recover().remove(&name);
                    log::info!("[systemd] Deleted timer {name}");
                }
                "create" => {
                    let timer: UserTimer =
                        serde_json::from_value(params).context("Invalid create params")?;
                    write_timer_unit_files(&timer.name, &timer).await?;
                    systemctl_user("enable", &format!("{}.timer", timer.name)).await?;
                    // Start the timer unit so it begins tracking the next elapse immediately.
                    // The timer unit (not the service) is started here — it arms the schedule
                    // without running the command. The service is only started via "start" action.
                    systemctl_user("start", &format!("{}.timer", timer.name)).await?;

                    let timer_name = timer.name.clone();
                    self.timers.lock_or_recover().insert(timer_name, timer);
                    log::info!("[systemd] Created timer {name}");
                }
                "update" => {
                    let timer: UserTimer =
                        serde_json::from_value(params).context("Invalid update params")?;
                    write_timer_unit_files(&name, &timer).await?;

                    self.timers.lock_or_recover().insert(name.clone(), timer);
                    log::info!("[systemd] Updated timer {name}");
                }
                other => log::warn!("[systemd] Unknown user-timer action: {other}"),
            }

            // Refresh timer state from D-Bus after actions
            if action != "delete" {
                let (active, enabled, last_trigger, next_elapse, last_exit_code) =
                    query_timer_dbus_state(&self.session_conn, &name, &timer_unit).await;
                let mut timers = self.timers.lock_or_recover();
                if let Some(t) = timers.get_mut(&name) {
                    t.active = active;
                    t.enabled = enabled;
                    t.last_trigger = last_trigger;
                    t.next_elapse = next_elapse;
                    t.last_exit_code = last_exit_code;
                }
            }

            // Push updated entity state to subscribed apps immediately.
            self.notifier.notify();
        } else {
            log::warn!("[systemd] Unknown entity type: {entity_type}");
        }

        Ok(serde_json::Value::Null)
    }

    async fn handle_subscriber_count_changed(&self, entity_type: String, count: usize) {
        if entity_type == entity::session::USER_SERVICE_ENTITY_TYPE {
            let previous = {
                let mut monitors = self.monitors.lock().await;
                let previous = monitors.user_service_subscribers;
                monitors.user_service_subscribers = count;
                previous
            };

            if previous == 0 && count > 0 {
                log::info!("[systemd] Starting user-service monitoring (subscribers={count})");
                self.start_service_monitoring().await;
                self.notifier.notify();
            } else if previous > 0 && count == 0 {
                log::info!("[systemd] Stopping user-service monitoring");
                self.stop_service_monitoring().await;
            }
        } else if entity_type == entity::session::USER_TIMER_ENTITY_TYPE {
            let previous = {
                let mut monitors = self.monitors.lock().await;
                let previous = monitors.user_timer_subscribers;
                monitors.user_timer_subscribers = count;
                previous
            };

            if previous == 0 && count > 0 {
                log::info!("[systemd] Starting user-timer monitoring (subscribers={count})");
                self.start_timer_monitoring().await;
                self.notifier.notify();
            } else if previous > 0 && count == 0 {
                log::info!("[systemd] Stopping user-timer monitoring");
                self.stop_timer_monitoring().await;
            }
        }
    }
}

/// Refresh the `enabled` field for all known services by re-querying `GetUnitFileState`.
/// Clones the service keys to avoid holding the mutex during D-Bus calls.
/// Returns true if any service's enabled state changed.
async fn refresh_all_enabled_states(
    services: &Arc<StdMutex<HashMap<String, UserService>>>,
    conn: &Connection,
) -> bool {
    let keys: Vec<(String, String)> = {
        let svc = services.lock_or_recover();
        svc.iter()
            .map(|(k, v)| (k.clone(), v.unit.clone()))
            .collect()
    };

    let manager = DbusService::new(
        conn,
        SYSTEMD1_DESTINATION,
        SYSTEMD1_MANAGER_PATH,
        SYSTEMD1_MANAGER_INTERFACE,
    );

    let mut updates: Vec<(String, bool)> = Vec::new();
    for (urn_id, unit_name) in &keys {
        let enabled = manager
            .try_call::<_, String>("GetUnitFileState", &(unit_name.as_str(),))
            .await
            .map(|s| unit_file_state_to_enabled(&s))
            .unwrap_or(false);
        updates.push((urn_id.clone(), enabled));
    }

    let mut svc = services.lock_or_recover();

    let mut any_changed = false;
    for (urn_id, enabled) in updates {
        if let Some(service) = svc.get_mut(&urn_id)
            && service.enabled != enabled
        {
            log::info!(
                "[systemd] {} enabled: {} -> {}",
                service.unit,
                service.enabled,
                enabled,
            );
            service.enabled = enabled;
            any_changed = true;
        }
    }

    any_changed
}

async fn refresh_timer_snapshot(
    conn: &Connection,
    timers: &Arc<StdMutex<HashMap<String, UserTimer>>>,
) -> Result<bool> {
    let new_map: HashMap<String, UserTimer> = scan_user_timers(conn).await?.into_iter().collect();
    let mut current = timers.lock_or_recover();
    let changed = *current != new_map;
    if changed {
        *current = new_map;
    }
    Ok(changed)
}

fn timer_unit_relevant(
    timers: &Arc<StdMutex<HashMap<String, UserTimer>>>,
    unit_name: &str,
) -> bool {
    if unit_name.ends_with(".timer") {
        return true;
    }

    if let Some(base) = unit_name.strip_suffix(".service") {
        return timers.lock_or_recover().contains_key(base);
    }

    false
}

async fn timer_path_relevant(
    conn: &Connection,
    timers: &Arc<StdMutex<HashMap<String, UserTimer>>>,
    obj_path: &str,
) -> bool {
    if !obj_path.contains("_2etimer") && !obj_path.contains("_2eservice") {
        return false;
    }

    let Ok(unit_proxy) = zbus::Proxy::new(
        conn,
        SYSTEMD1_DESTINATION,
        obj_path,
        "org.freedesktop.systemd1.Unit",
    )
    .await
    else {
        return false;
    };

    let Ok(unit_name) = unit_proxy.get_property::<String>("Id").await else {
        return false;
    };

    timer_unit_relevant(timers, &unit_name)
}

/// Monitor timer-related systemd D-Bus signals and refresh the timer snapshot on demand.
async fn monitor_timer_signals(
    conn: Connection,
    timers: Arc<StdMutex<HashMap<String, UserTimer>>>,
    notifier: EntityNotifier,
) -> Result<()> {
    let props_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SYSTEMD1_DESTINATION)?
        .interface(IFACE_PROPERTIES)?
        .member("PropertiesChanged")?
        .build();

    let manager_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SYSTEMD1_DESTINATION)?
        .interface(SYSTEMD1_MANAGER_INTERFACE)?
        .build();

    let dbus_proxy = zbus::fdo::DBusProxy::new(&conn)
        .await
        .context("Failed to create DBus proxy")?;

    dbus_proxy
        .add_match_rule(props_rule)
        .await
        .context("Failed to add timer PropertiesChanged match rule")?;

    dbus_proxy
        .add_match_rule(manager_rule)
        .await
        .context("Failed to add timer Manager signal match rule")?;

    log::info!("[systemd] Listening for user timer signals");

    let mut stream = zbus::MessageStream::from(&conn);
    while let Some(msg) = stream.next().await {
        let msg = match msg {
            Ok(m) => m,
            Err(e) => {
                log::warn!("[systemd] Timer D-Bus stream error: {e}");
                continue;
            }
        };

        let header = msg.header();
        let member = match header.member() {
            Some(m) => m.as_str().to_string(),
            None => continue,
        };
        let iface = match header.interface() {
            Some(i) => i.as_str().to_string(),
            None => continue,
        };

        let mut should_refresh = false;

        if iface == IFACE_PROPERTIES && member == "PropertiesChanged" {
            let obj_path = match header.path() {
                Some(p) => p.to_string(),
                None => continue,
            };

            let Ok((prop_iface, _props, _invalidated)) =
                msg.body()
                    .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
            else {
                continue;
            };

            if matches!(
                prop_iface.as_str(),
                "org.freedesktop.systemd1.Unit"
                    | "org.freedesktop.systemd1.Timer"
                    | "org.freedesktop.systemd1.Service"
            ) {
                should_refresh = timer_path_relevant(&conn, &timers, &obj_path).await;
            }
        } else if iface == SYSTEMD1_MANAGER_INTERFACE
            && (member == "UnitNew" || member == "UnitRemoved")
        {
            let Ok((unit_name, _obj_path)) = msg
                .body()
                .deserialize::<(String, zbus::zvariant::OwnedObjectPath)>()
            else {
                continue;
            };

            should_refresh = timer_unit_relevant(&timers, &unit_name);
        } else if iface == SYSTEMD1_MANAGER_INTERFACE && member == "UnitFilesChanged" {
            should_refresh = true;
        }

        if should_refresh {
            match refresh_timer_snapshot(&conn, &timers).await {
                Ok(true) => {
                    notifier.notify();
                }
                Ok(false) => {}
                Err(e) => log::debug!("[systemd] Timer refresh failed after signal: {e}"),
            }
        }
    }

    log::warn!("[systemd] Timer signal stream ended -- timer monitoring is now unresponsive");

    Ok(())
}

fn event_targets_timer_dir(event_paths: &[PathBuf], user_dir: &Path) -> bool {
    event_paths.iter().any(|path| {
        path.starts_with(user_dir)
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| matches!(ext, "timer" | "service"))
    })
}

/// Watch `~/.config/systemd/user/` while timer subscribers exist.
async fn watch_timer_unit_dir(
    conn: Connection,
    timers: Arc<StdMutex<HashMap<String, UserTimer>>>,
    notifier: EntityNotifier,
) -> Result<()> {
    let Some(user_dir) = user_unit_dir() else {
        return Ok(());
    };

    let watch_path = if user_dir.exists() {
        user_dir.clone()
    } else if let Some(parent) = user_dir.parent().filter(|p| p.exists()) {
        parent.to_path_buf()
    } else {
        return Ok(());
    };

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<notify::Result<notify::Event>>();
    let mut watcher = RecommendedWatcher::new(
        move |result| {
            let _ = tx.send(result);
        },
        notify::Config::default(),
    )
    .context("Failed to create timer file watcher")?;

    watcher
        .watch(&watch_path, RecursiveMode::NonRecursive)
        .with_context(|| format!("Failed to watch {}", watch_path.display()))?;

    log::info!(
        "[systemd] Watching {} for timer unit changes",
        watch_path.display()
    );

    while let Some(result) = rx.recv().await {
        let event = match result {
            Ok(event) => event,
            Err(e) => {
                log::warn!("[systemd] Timer file watcher error: {e}");
                continue;
            }
        };

        let is_structural = matches!(
            event.kind,
            EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
        ) && !matches!(event.kind, EventKind::Access(_));

        if !is_structural || !event_targets_timer_dir(&event.paths, &user_dir) {
            continue;
        }

        match refresh_timer_snapshot(&conn, &timers).await {
            Ok(true) => {
                notifier.notify();
            }
            Ok(false) => {}
            Err(e) => log::debug!("[systemd] Timer refresh failed after file event: {e}"),
        }
    }

    Ok(())
}

/// Monitor PropertiesChanged, UnitNew, and UnitRemoved signals on the session bus.
async fn monitor_service_signals(
    conn: Connection,
    services: Arc<StdMutex<HashMap<String, UserService>>>,
    notifier: EntityNotifier,
) -> Result<()> {
    // Match PropertiesChanged on the systemd1 namespace
    let props_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SYSTEMD1_DESTINATION)?
        .interface(IFACE_PROPERTIES)?
        .member("PropertiesChanged")?
        .build();

    // Match UnitNew and UnitRemoved from the manager
    let manager_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SYSTEMD1_DESTINATION)?
        .interface(SYSTEMD1_MANAGER_INTERFACE)?
        .build();

    let dbus_proxy = zbus::fdo::DBusProxy::new(&conn)
        .await
        .context("Failed to create DBus proxy")?;

    dbus_proxy
        .add_match_rule(props_rule)
        .await
        .context("Failed to add PropertiesChanged match rule")?;

    dbus_proxy
        .add_match_rule(manager_rule)
        .await
        .context("Failed to add Manager signal match rule")?;

    log::info!("[systemd] Listening for user service signals");

    let mut stream = zbus::MessageStream::from(&conn);
    while let Some(msg) = stream.next().await {
        let msg = match msg {
            Ok(m) => m,
            Err(e) => {
                log::warn!("[systemd] D-Bus stream error: {e}");
                continue;
            }
        };

        let header = msg.header();
        let member = match header.member() {
            Some(m) => m.as_str().to_string(),
            None => continue,
        };
        let iface = match header.interface() {
            Some(i) => i.as_str().to_string(),
            None => continue,
        };

        let mut changed = false;

        if iface == IFACE_PROPERTIES && member == "PropertiesChanged" {
            let obj_path = match header.path() {
                Some(p) => p.to_string(),
                None => continue,
            };

            // Filter to only .service unit paths
            // systemd1 unit paths look like /org/freedesktop/systemd1/unit/pipewire_2eservice
            if !obj_path.contains("_2eservice") {
                continue;
            }

            let Ok((prop_iface, props, _invalidated)) =
                msg.body()
                    .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
            else {
                continue;
            };

            if prop_iface != "org.freedesktop.systemd1.Unit" {
                continue;
            }

            // Extract unit name from changed properties or find it from the path
            changed = handle_unit_properties_changed(&services, &props, &obj_path, &conn).await;
        } else if iface == SYSTEMD1_MANAGER_INTERFACE && member == "UnitNew" {
            let Ok((unit_name, _obj_path)) = msg
                .body()
                .deserialize::<(String, zbus::zvariant::OwnedObjectPath)>()
            else {
                continue;
            };

            if !unit_name.ends_with(".service") {
                continue;
            }

            log::info!("[systemd] UnitNew: {unit_name}");
            changed = handle_unit_new(&services, &unit_name, &conn).await;
        } else if iface == SYSTEMD1_MANAGER_INTERFACE && member == "UnitRemoved" {
            let Ok((unit_name, _obj_path)) = msg
                .body()
                .deserialize::<(String, zbus::zvariant::OwnedObjectPath)>()
            else {
                continue;
            };

            if !unit_name.ends_with(".service") {
                continue;
            }

            log::info!("[systemd] UnitRemoved: {unit_name}");
            let urn_id = unit_to_urn_id(&unit_name);
            let mut svc = services.lock_or_recover();
            if let Some(service) = svc.get_mut(&urn_id)
                && (service.active_state != "inactive" || service.sub_state != "dead")
            {
                service.active_state = "inactive".to_string();
                service.sub_state = "dead".to_string();
                changed = true;
            }
        } else if iface == SYSTEMD1_MANAGER_INTERFACE && member == "UnitFilesChanged" {
            log::info!("[systemd] UnitFilesChanged signal received");
            changed = refresh_all_enabled_states(&services, &conn).await;
        }

        if changed {
            notifier.notify();
        }
    }

    log::warn!("[systemd] D-Bus signal stream ended -- service monitoring is now unresponsive");

    Ok(())
}

/// Handle PropertiesChanged for a unit. Read updated state from the unit object.
async fn handle_unit_properties_changed(
    services: &Arc<StdMutex<HashMap<String, UserService>>>,
    props: &HashMap<String, OwnedValue>,
    obj_path: &str,
    conn: &Connection,
) -> bool {
    // Try to read Id property from the unit to find the unit name
    let unit_proxy = match zbus::Proxy::new(
        conn,
        SYSTEMD1_DESTINATION,
        obj_path,
        "org.freedesktop.systemd1.Unit",
    )
    .await
    {
        Ok(p) => p,
        Err(e) => {
            log::debug!("[systemd] Failed to create unit proxy for {obj_path}: {e}");
            return false;
        }
    };

    let unit_name: String = match unit_proxy.get_property("Id").await {
        Ok(id) => id,
        Err(e) => {
            log::debug!("[systemd] Failed to get Id for {obj_path}: {e}");
            return false;
        }
    };

    if !unit_name.ends_with(".service") {
        return false;
    }

    let urn_id = unit_to_urn_id(&unit_name);

    let mut svc = services.lock_or_recover();

    let Some(service) = svc.get_mut(&urn_id) else {
        return false;
    };

    let mut changed = false;

    if let Some(active_val) = props.get("ActiveState")
        && let Ok(active_state) = String::try_from(active_val.clone())
        && service.active_state != active_state
    {
        log::info!(
            "[systemd] {} active_state: {} -> {}",
            unit_name,
            service.active_state,
            active_state,
        );
        service.active_state = active_state;
        changed = true;
    }

    if let Some(sub_val) = props.get("SubState")
        && let Ok(sub_state) = String::try_from(sub_val.clone())
        && service.sub_state != sub_state
    {
        log::debug!(
            "[systemd] {} sub_state: {} -> {}",
            unit_name,
            service.sub_state,
            sub_state,
        );
        service.sub_state = sub_state;
        changed = true;
    }

    changed
}

/// Handle UnitNew signal: add a newly loaded service to the map.
async fn handle_unit_new(
    services: &Arc<StdMutex<HashMap<String, UserService>>>,
    unit_name: &str,
    conn: &Connection,
) -> bool {
    let urn_id = unit_to_urn_id(unit_name);

    // Check if we already have it
    {
        let svc = services.lock_or_recover();
        if svc.contains_key(&urn_id) {
            return false;
        }
    }

    // Read properties for the new unit
    let manager = DbusService::new(
        conn,
        SYSTEMD1_DESTINATION,
        SYSTEMD1_MANAGER_PATH,
        SYSTEMD1_MANAGER_INTERFACE,
    );

    let unit_path: zbus::zvariant::OwnedObjectPath =
        match manager.try_call("GetUnit", &(unit_name,)).await {
            Some(p) => p,
            None => return false,
        };

    let unit_proxy = match zbus::Proxy::new(
        conn,
        SYSTEMD1_DESTINATION,
        unit_path.as_str(),
        "org.freedesktop.systemd1.Unit",
    )
    .await
    {
        Ok(p) => p,
        Err(e) => {
            log::warn!("[systemd] Failed to create unit proxy for {unit_name}: {e}");
            return false;
        }
    };

    let description = unit_proxy
        .get_property::<String>("Description")
        .await
        .unwrap_or_default();
    let active_state = unit_proxy
        .get_property::<String>("ActiveState")
        .await
        .unwrap_or_else(|_| "unknown".to_string());
    let sub_state = unit_proxy
        .get_property::<String>("SubState")
        .await
        .unwrap_or_else(|_| "unknown".to_string());

    // Get unit file state for enabled
    let enabled = manager
        .try_call::<_, String>("GetUnitFileState", &(unit_name,))
        .await
        .map(|s| unit_file_state_to_enabled(&s))
        .unwrap_or(false);

    let svc = UserService {
        unit: unit_name.to_string(),
        description,
        active_state,
        enabled,
        sub_state,
    };

    let mut services = services.lock_or_recover();
    services.insert(urn_id, svc);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: simulates the UnitRemoved in-place update logic from monitor_service_signals().
    /// Returns (changed, service_still_in_map).
    fn simulate_unit_removed(
        services: &mut HashMap<String, UserService>,
        unit_name: &str,
    ) -> (bool, bool) {
        let urn_id = unit_to_urn_id(unit_name);
        let mut changed = false;
        if let Some(service) = services.get_mut(&urn_id)
            && (service.active_state != "inactive" || service.sub_state != "dead")
        {
            service.active_state = "inactive".to_string();
            service.sub_state = "dead".to_string();
            changed = true;
        }
        let still_present = services.contains_key(&urn_id);
        (changed, still_present)
    }

    /// Helper: simulates the refresh_service() GetUnit failure in-place update logic.
    /// Returns whether the service was considered changed.
    fn simulate_refresh_failure_update(
        services: &mut HashMap<String, UserService>,
        unit: &str,
        enabled: bool,
    ) -> bool {
        let urn_id = unit_to_urn_id(unit);
        if let Some(svc) = services.get_mut(&urn_id) {
            let was_different =
                svc.active_state != "inactive" || svc.sub_state != "dead" || svc.enabled != enabled;
            svc.active_state = "inactive".to_string();
            svc.sub_state = "dead".to_string();
            svc.enabled = enabled;
            return was_different;
        }
        false
    }

    fn make_service(active_state: &str, sub_state: &str, enabled: bool) -> UserService {
        UserService {
            unit: "test.service".to_string(),
            description: "Test service".to_string(),
            active_state: active_state.to_string(),
            enabled,
            sub_state: sub_state.to_string(),
        }
    }

    #[test]
    fn unit_removed_updates_active_service_in_place() {
        let mut services = HashMap::new();
        services.insert("test".to_string(), make_service("active", "running", true));

        let (changed, still_present) = simulate_unit_removed(&mut services, "test.service");

        assert!(
            changed,
            "should report changed when transitioning from active to inactive"
        );
        assert!(still_present, "service must NOT be removed from the map");
        let svc = &services["test"];
        assert_eq!(svc.active_state, "inactive");
        assert_eq!(svc.sub_state, "dead");
        // enabled and description must be preserved
        assert!(svc.enabled);
        assert_eq!(svc.description, "Test service");
    }

    #[test]
    fn unit_removed_noop_for_already_inactive() {
        let mut services = HashMap::new();
        services.insert("test".to_string(), make_service("inactive", "dead", false));

        let (changed, still_present) = simulate_unit_removed(&mut services, "test.service");

        assert!(
            !changed,
            "should not report changed when already inactive/dead"
        );
        assert!(still_present, "service must remain in the map");
    }

    #[test]
    fn unit_removed_ignores_unknown_service() {
        let mut services = HashMap::new();
        services.insert("known".to_string(), make_service("active", "running", true));

        let (changed, still_present) = simulate_unit_removed(&mut services, "unknown.service");

        assert!(!changed, "should not report changed for unknown service");
        assert!(!still_present, "unknown service should not appear in map");
        // known service must be untouched
        assert_eq!(services["known"].active_state, "active");
    }

    #[test]
    fn refresh_failure_updates_active_service_in_place() {
        let mut services = HashMap::new();
        services.insert(
            "pipewire".to_string(),
            make_service("active", "running", true),
        );

        let changed = simulate_refresh_failure_update(&mut services, "pipewire.service", false);

        assert!(changed, "should report changed when state differs");
        let svc = &services["pipewire"];
        assert_eq!(svc.active_state, "inactive");
        assert_eq!(svc.sub_state, "dead");
        assert!(
            !svc.enabled,
            "enabled should be updated to the queried value"
        );
        assert_eq!(
            svc.description, "Test service",
            "description must be preserved"
        );
    }

    #[test]
    fn refresh_failure_detects_enabled_change_only() {
        let mut services = HashMap::new();
        services.insert("test".to_string(), make_service("inactive", "dead", true));

        let changed = simulate_refresh_failure_update(&mut services, "test.service", false);

        assert!(changed, "should report changed when only enabled differs");
        assert!(!services["test"].enabled);
    }

    #[test]
    fn refresh_failure_noop_when_already_matching() {
        let mut services = HashMap::new();
        services.insert("test".to_string(), make_service("inactive", "dead", false));

        let changed = simulate_refresh_failure_update(&mut services, "test.service", false);

        assert!(
            !changed,
            "should not report changed when state already matches"
        );
    }

    #[test]
    fn refresh_failure_returns_false_for_unknown_service() {
        let mut services = HashMap::new();

        let changed = simulate_refresh_failure_update(&mut services, "unknown.service", true);

        assert!(!changed, "should return false for unknown service");
        assert!(
            !services.contains_key("unknown"),
            "should not insert unknown service"
        );
    }

    /// Helper: simulates the basename extraction + template filtering from list_unit_files().
    fn filter_unit_file_path(file_path: &str) -> Option<String> {
        let basename = file_path.rsplit('/').next().unwrap_or(file_path);
        if basename.contains('@') {
            return None;
        }
        Some(basename.to_string())
    }

    /// Helper: simulates the load_services() merge logic for unit files.
    /// Inserts new services with inactive/dead state, skips existing entries.
    /// Returns count of added services.
    fn simulate_unit_file_merge(
        services: &mut HashMap<String, UserService>,
        unit_files: &[(&str, &str)],
    ) -> usize {
        let mut added = 0;
        for (unit_name, file_state) in unit_files {
            let urn_id = unit_to_urn_id(unit_name);
            if services.contains_key(&urn_id) {
                continue;
            }
            services.insert(
                urn_id,
                UserService {
                    unit: unit_name.to_string(),
                    description: String::new(),
                    active_state: "inactive".to_string(),
                    sub_state: "dead".to_string(),
                    enabled: unit_file_state_to_enabled(file_state),
                },
            );
            added += 1;
        }
        added
    }

    /// Helper: simulates the refresh_all_enabled_states() update logic.
    /// Given a list of (urn_id, new_enabled) pairs, applies updates to the map.
    /// Returns true if any service changed.
    fn simulate_enabled_state_refresh(
        services: &mut HashMap<String, UserService>,
        updates: &[(&str, bool)],
    ) -> bool {
        let mut any_changed = false;
        for (urn_id, enabled) in updates {
            if let Some(service) = services.get_mut(*urn_id)
                && service.enabled != *enabled
            {
                service.enabled = *enabled;
                any_changed = true;
            }
        }
        any_changed
    }

    #[test]
    fn filter_unit_file_extracts_basename() {
        assert_eq!(
            filter_unit_file_path("/usr/lib/systemd/user/pipewire.service"),
            Some("pipewire.service".to_string()),
        );
    }

    #[test]
    fn filter_unit_file_handles_bare_name() {
        assert_eq!(
            filter_unit_file_path("pipewire.service"),
            Some("pipewire.service".to_string()),
        );
    }

    #[test]
    fn filter_unit_file_rejects_template_units() {
        assert_eq!(
            filter_unit_file_path("/usr/lib/systemd/user/dbus-broker@.service"),
            None,
        );
        assert_eq!(
            filter_unit_file_path("/usr/lib/systemd/user/app-flatpak-com.example@123.service"),
            None,
        );
    }

    #[test]
    fn unit_file_merge_inserts_new_services() {
        let mut services = HashMap::new();

        let added = simulate_unit_file_merge(
            &mut services,
            &[
                ("pipewire.service", "enabled"),
                ("wireplumber.service", "disabled"),
            ],
        );

        assert_eq!(added, 2);
        assert_eq!(services.len(), 2);
        let pw = &services["pipewire"];
        assert_eq!(pw.active_state, "inactive");
        assert_eq!(pw.sub_state, "dead");
        assert!(pw.enabled);
        assert!(pw.description.is_empty());

        let wp = &services["wireplumber"];
        assert!(!wp.enabled);
    }

    #[test]
    fn unit_file_merge_skips_existing_services() {
        let mut services = HashMap::new();
        services.insert(
            "pipewire".to_string(),
            make_service("active", "running", true),
        );

        let added = simulate_unit_file_merge(
            &mut services,
            &[
                ("pipewire.service", "disabled"),
                ("wireplumber.service", "enabled"),
            ],
        );

        assert_eq!(
            added, 1,
            "should only add wireplumber, not overwrite pipewire"
        );
        assert_eq!(services.len(), 2);
        // pipewire must retain its original state
        assert_eq!(services["pipewire"].active_state, "active");
        assert!(
            services["pipewire"].enabled,
            "existing pipewire must not be overwritten"
        );
    }

    #[test]
    fn enabled_state_refresh_updates_changed_services() {
        let mut services = HashMap::new();
        services.insert(
            "pipewire".to_string(),
            make_service("active", "running", true),
        );
        services.insert(
            "wireplumber".to_string(),
            make_service("active", "running", false),
        );

        let changed = simulate_enabled_state_refresh(
            &mut services,
            &[("pipewire", false), ("wireplumber", true)],
        );

        assert!(changed);
        assert!(!services["pipewire"].enabled);
        assert!(services["wireplumber"].enabled);
    }

    #[test]
    fn enabled_state_refresh_noop_when_unchanged() {
        let mut services = HashMap::new();
        services.insert(
            "pipewire".to_string(),
            make_service("active", "running", true),
        );

        let changed = simulate_enabled_state_refresh(&mut services, &[("pipewire", true)]);

        assert!(
            !changed,
            "should not report changed when enabled state is the same"
        );
    }

    #[test]
    fn enabled_state_refresh_ignores_unknown_services() {
        let mut services = HashMap::new();
        services.insert(
            "pipewire".to_string(),
            make_service("active", "running", true),
        );

        let changed = simulate_enabled_state_refresh(&mut services, &[("unknown", false)]);

        assert!(!changed, "should not report changed for unknown service");
        assert!(!services.contains_key("unknown"));
    }

    /// Task 3 / Test 5.1: After the GetUnit-failure update path runs, the service
    /// remains in the map with active_state "inactive" and sub_state "dead".
    /// Uses the extracted pure function `simulate_refresh_failure_update`.
    #[test]
    fn refresh_service_preserves_on_get_unit_failure() {
        let mut services = HashMap::new();
        services.insert(
            "pipewire".to_string(),
            UserService {
                unit: "pipewire.service".to_string(),
                description: "PipeWire Multimedia Service".to_string(),
                active_state: "active".to_string(),
                enabled: true,
                sub_state: "running".to_string(),
            },
        );

        let changed = simulate_refresh_failure_update(&mut services, "pipewire.service", true);

        assert!(changed);
        assert!(
            services.contains_key("pipewire"),
            "service must remain in map"
        );
        let svc = &services["pipewire"];
        assert_eq!(svc.active_state, "inactive");
        assert_eq!(svc.sub_state, "dead");
        assert_eq!(svc.unit, "pipewire.service", "unit must be preserved");
        assert_eq!(
            svc.description, "PipeWire Multimedia Service",
            "description must be preserved"
        );
    }

    /// Task 3 / Test 5.2: Given an active service, simulating UnitRemoved sets
    /// active_state to "inactive" and sub_state to "dead" without removing the entry.
    /// Uses the extracted pure function `simulate_unit_removed`.
    #[test]
    fn unit_removed_preserves_tracked_service() {
        let mut services = HashMap::new();
        services.insert(
            "wireplumber".to_string(),
            UserService {
                unit: "wireplumber.service".to_string(),
                description: "WirePlumber Session Manager".to_string(),
                active_state: "active".to_string(),
                enabled: true,
                sub_state: "running".to_string(),
            },
        );

        let (changed, still_present) = simulate_unit_removed(&mut services, "wireplumber.service");

        assert!(changed, "active -> inactive should report changed");
        assert!(still_present, "service must NOT be removed from the map");
        let svc = &services["wireplumber"];
        assert_eq!(svc.active_state, "inactive");
        assert_eq!(svc.sub_state, "dead");
        assert_eq!(svc.unit, "wireplumber.service", "unit must be preserved");
        assert_eq!(
            svc.description, "WirePlumber Session Manager",
            "description must be preserved"
        );
        assert!(svc.enabled, "enabled must be preserved");
    }

    /// Task 3 / Test 5.3: Calling enabled-state update with "disabled" sets enabled
    /// to false and returns true (changed). Calling again returns false (unchanged).
    /// Uses the extracted pure function `simulate_enabled_state_refresh`.
    #[test]
    fn unit_file_state_refresh_updates_enabled() {
        let mut services = HashMap::new();
        services.insert(
            "xdg-desktop-portal".to_string(),
            UserService {
                unit: "xdg-desktop-portal.service".to_string(),
                description: "Portal service".to_string(),
                active_state: "active".to_string(),
                enabled: true,
                sub_state: "running".to_string(),
            },
        );

        // First call: enabled true -> false should report changed
        let changed =
            simulate_enabled_state_refresh(&mut services, &[("xdg-desktop-portal", false)]);
        assert!(changed, "enabled true->false should report changed");
        assert!(!services["xdg-desktop-portal"].enabled);

        // Second call: enabled false -> false should report no change
        let changed =
            simulate_enabled_state_refresh(&mut services, &[("xdg-desktop-portal", false)]);
        assert!(!changed, "same enabled state should not report changed");
    }
}
