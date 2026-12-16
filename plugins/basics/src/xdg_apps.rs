//! XDG Applications plugin -- provides app entities from .desktop files.

use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use waft_i18n::system_locale;
use waft_plugin::*;
use waft_protocol::{JsonSchema, description::*};
use crate::xdg::desktop_file::strip_exec_field_codes;
use crate::xdg::scanner::{DiscoveredApp, scan_apps, xdg_app_dirs};

/// Shared plugin state: current discovered apps indexed by stem.
struct XdgAppsPlugin {
    apps: Arc<Mutex<HashMap<String, DiscoveredApp>>>,
    dirs: Vec<PathBuf>,
    locale: String,
}

impl XdgAppsPlugin {
    fn new() -> Self {
        let dirs = xdg_app_dirs();
        let apps = scan_apps(&dirs);
        let map: HashMap<String, DiscoveredApp> =
            apps.into_iter().map(|a| (a.stem.clone(), a)).collect();
        Self {
            apps: Arc::new(Mutex::new(map)),
            dirs,
            locale: system_locale(),
        }
    }
}

#[async_trait::async_trait]
impl Plugin for XdgAppsPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        let apps = self.apps.lock_or_recover();

        apps.values()
            .map(|app| {
                let entity_data = entity::app::App {
                    name: app.entry.resolve_name(&self.locale).to_string(),
                    icon: app.entry.icon.clone(),
                    available: true,
                    keywords: app.entry.keywords.clone(),
                    description: app.entry.description.clone(),
                };
                Entity::new(
                    Urn::new("xdg-apps", entity::app::ENTITY_TYPE, &app.stem),
                    entity::app::ENTITY_TYPE,
                    &entity_data,
                )
            })
            .collect()
    }

    async fn handle_action(
        &self,
        urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        let stem = urn.id().to_string();
        match action.as_str() {
            "open" => {
                let exec = {
                    let apps = self.apps.lock_or_recover();
                    apps.get(&stem)
                        .map(|a| strip_exec_field_codes(&a.entry.exec))
                };

                let Some(exec) = exec else {
                    log::warn!("[xdg-apps] open: app '{stem}' not found");
                    return Ok(serde_json::Value::Null);
                };

                let parts: Vec<&str> = exec.split_whitespace().collect();
                if parts.is_empty() {
                    log::warn!("[xdg-apps] open: empty exec for '{stem}'");
                    return Ok(serde_json::Value::Null);
                }

                // Project-aware launch (launcher Ctrl+Enter): params
                // {"project": "<name>"} runs the app inside that project
                // container via `waft project run` (slice + XDG redirect
                // + shims). The CLI waits for the scope, so the waiter
                // thread below reaps it exactly like a direct spawn.
                let mut cmd = match params
                    .get("project")
                    .and_then(serde_json::Value::as_str)
                {
                    Some(project) => {
                        let waft_bin = std::env::current_exe()
                            .ok()
                            .and_then(|p| p.parent().map(|d| d.join("waft")))
                            .unwrap_or_else(|| std::path::PathBuf::from("waft"));
                        let mut cmd = std::process::Command::new(&waft_bin);
                        cmd.arg("project").arg("run").arg(project).arg("--");
                        cmd
                    }
                    None => {
                        let mut cmd = std::process::Command::new(parts[0]);
                        for arg in &parts[1..] {
                            cmd.arg(arg);
                        }
                        cmd
                    }
                };
                for arg in &parts[1..] {
                    cmd.arg(arg);
                }
                cmd.process_group(0)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());

                match cmd.spawn() {
                    Ok(child) => {
                        std::thread::spawn(move || {
                            let mut child = child;
                            match child.wait() {
                                Ok(status) => {
                                    log::debug!("[xdg-apps] '{stem}' exited: {status}");
                                }
                                Err(e) => {
                                    log::warn!("[xdg-apps] wait failed for '{stem}': {e}");
                                }
                            }
                        });
                    }
                    Err(e) => {
                        log::error!("[xdg-apps] failed to spawn '{stem}': {e}");
                        return Err(e.into());
                    }
                }
            }
            other => {
                log::debug!("[xdg-apps] unknown action: {other}");
            }
        }
        Ok(serde_json::Value::Null)
    }

    fn can_stop(&self) -> bool {
        // Bundled plugin: the daemon must not disconnect individual
        // identities (no mechanism to re-open one connection inside the
        // running bundle).
        false
    }

    fn describe(&self) -> Option<PluginDescription> {
        Some(PluginDescription {
            name: "xdg-apps".to_string(),
            display_name: "XDG Applications".to_string(),
            description: "Enumerates installed applications from XDG .desktop files".to_string(),
            entity_types: vec![EntityTypeDescription {
                entity_type: entity::app::ENTITY_TYPE.to_string(),
                display_name: "Application".to_string(),
                description: "A launchable application from a .desktop file".to_string(),
                properties: vec![
                    PropertyDescription {
                        name: "name".to_string(),
                        label: "Name".to_string(),
                        description: "Application display name".to_string(),
                        value_type: PropertyValueType::String,
                    },
                    PropertyDescription {
                        name: "icon".to_string(),
                        label: "Icon".to_string(),
                        description: "Themed icon name or file path".to_string(),
                        value_type: PropertyValueType::String,
                    },
                    PropertyDescription {
                        name: "available".to_string(),
                        label: "Available".to_string(),
                        description: "Always true for XDG apps".to_string(),
                        value_type: PropertyValueType::Bool,
                    },
                    PropertyDescription {
                        name: "keywords".to_string(),
                        label: "Keywords".to_string(),
                        description: "Search keywords from Keywords= field".to_string(),
                        value_type: PropertyValueType::String,
                    },
                    PropertyDescription {
                        name: "description".to_string(),
                        label: "Description".to_string(),
                        description: "App description from Comment= field".to_string(),
                        value_type: PropertyValueType::String,
                    },
                ],
                actions: vec![ActionDescription {
                    name: "open".to_string(),
                    label: "Open".to_string(),
                    description: "Launch the application".to_string(),
                    params: vec![],
                    params_schema: Some(JsonSchema::object().closed()),
                    result_schema: None,
                    error_codes: vec!["action.execution".to_string()],
                }],
                data_schema: Some(
                    JsonSchema::object()
                        .with_property("name", JsonSchema::string(), true)
                        .with_property("icon", JsonSchema::string(), true)
                        .with_property("available", JsonSchema::boolean(), true)
                        .with_property("keywords", JsonSchema::string(), true)
                        .with_property("description", JsonSchema::string(), true)
                        .closed(),
                ),
            }],
        })
    }
}

/// Bundle entry: identity + async constructor for the bundle runner.
pub fn entry() -> waft_plugin::BundlePluginEntry {
    waft_plugin::BundlePluginEntry {
        manifest: waft_plugin::BundlePluginManifestEntry {
            name: "xdg-apps".to_string(),
            entity_types: vec![entity::app::ENTITY_TYPE.to_string()],
            description: "Enumerates installed applications from XDG .desktop files".to_string(),
            exclusive_actions: vec![],
        },
        build: Box::new(|notifier| Box::pin(async move {
            let plugin = XdgAppsPlugin::new();
            let apps_ref = plugin.apps.clone();
            let dirs = plugin.dirs.clone();

            waft_plugin::spawn_monitored("xdg-apps/file-watcher", async move {
                watch_dirs(dirs, apps_ref, notifier).await
            });

            Ok(Box::new(plugin) as Box<dyn Plugin>)
        })),
    }
}

async fn watch_dirs(
    dirs: Vec<PathBuf>,
    apps: Arc<Mutex<HashMap<String, DiscoveredApp>>>,
    notifier: EntityNotifier,
) -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel::<notify::Result<Event>>();

    let mut watcher = RecommendedWatcher::new(tx, notify::Config::default())
        .context("failed to create file watcher")?;

    for dir in &dirs {
        if dir.exists()
            && let Err(e) = watcher.watch(dir, RecursiveMode::NonRecursive)
        {
            log::warn!("[xdg-apps] could not watch {dir:?}: {e}");
        }
    }

    // Process events in a blocking thread to avoid blocking the tokio runtime
    tokio::task::spawn_blocking(move || {
        let _watcher = watcher; // Keep watcher alive
        for result in rx {
            match result {
                Ok(event) => {
                    // Only react to structural changes: files created, removed,
                    // or renamed. Skip Access/Open/Close events — those are
                    // generated by scan_apps() itself reading files, which would
                    // create a feedback loop that saturates the CPU.
                    let is_structural = matches!(
                        event.kind,
                        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_)
                    ) && !matches!(event.kind, EventKind::Access(_));

                    if !is_structural {
                        continue;
                    }

                    let new_apps = scan_apps(&dirs);
                    let new_map: HashMap<String, DiscoveredApp> =
                        new_apps.into_iter().map(|a| (a.stem.clone(), a)).collect();

                    *apps.lock_or_recover() = new_map;

                    if !notifier.notify() {
                        // Runtime has stopped (CanStop from daemon). Exit the
                        // watcher thread so it doesn't spin forever logging errors.
                        log::debug!("[xdg-apps] runtime stopped, exiting watcher");
                        break;
                    }
                    log::debug!("[xdg-apps] app list refreshed after file system change");
                }
                Err(e) => {
                    log::warn!("[xdg-apps] watcher error: {e}");
                }
            }
        }
        log::debug!("[xdg-apps] watcher channel closed");
    })
    .await
    .context("watcher thread panicked")?;

    Ok(())
}
