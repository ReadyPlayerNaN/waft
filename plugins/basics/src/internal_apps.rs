//! Internal apps plugin -- provides app entities for waft applications.
//!
//! Discovers internal waft binaries (currently waft-settings) and exposes
//! them as `app` entities. Supports "open" and "open-page" actions to
//! launch the application, optionally targeting a specific page.

use std::sync::Arc;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use waft_plugin::*;
use waft_protocol::{JsonSchema, description::*};

/// Internal apps plugin.
struct InternalAppsPlugin {
    settings_path: Option<PathBuf>,
}

impl InternalAppsPlugin {
    async fn new() -> Self {
        let settings_path = Self::resolve_binary("waft-settings").await;
        log::info!("[internal-apps] waft-settings path: {settings_path:?}");
        Self { settings_path }
    }

    /// Resolve a binary path using the same search order as the daemon's auto-detection:
    /// 1. `$WAFT_DAEMON_DIR` (explicit override)
    /// 2. `./target/debug` (dev builds without env var)
    /// 3. `./target/release` (release builds without env var)
    /// 4. `$PATH` via `which` (installed system binaries)
    async fn resolve_binary(name: &str) -> Option<PathBuf> {
        // 1. Check WAFT_DAEMON_DIR (explicit override)
        if let Ok(dir) = std::env::var("WAFT_DAEMON_DIR") {
            let candidate = PathBuf::from(&dir).join(name);
            if candidate.is_file() {
                log::debug!("[internal-apps] Found {name} in WAFT_DAEMON_DIR: {candidate:?}");
                return Some(candidate);
            }
        }

        // 2 & 3. Auto-detect from standard build output dirs (mirrors daemon logic)
        for dir in &["./target/debug", "./target/release"] {
            let candidate = PathBuf::from(dir).join(name);
            if candidate.is_file() {
                log::debug!("[internal-apps] Found {name} in {dir}: {candidate:?}");
                return Some(candidate);
            }
        }

        // 4. Fall back to PATH via `which`
        match tokio::process::Command::new("which")
            .arg(name)
            .output()
            .await
        {
            Ok(output) if output.status.success() => {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                Some(PathBuf::from(path))
            }
            Ok(_) => {
                log::debug!("[internal-apps] {name} not found in PATH");
                None
            }
            Err(e) => {
                log::debug!("[internal-apps] Failed to check for {name} binary: {e}");
                None
            }
        }
    }

    /// Spawn waft-settings with optional arguments, reaping the child process.
    fn spawn_settings(path: &PathBuf, args: &[&str],params:&serde_json::Value) -> anyhow::Result<()> {
        let mut cmd = Command::new(path);
        let session:waft_protocol::graphical_session::GraphicalSession=serde_json::from_value(params["_waft_session"].clone()).map_err(|_|anyhow::anyhow!("choose a graphical session to open Settings"))?;
        session.configure(&mut cmd);
        for arg in args {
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
                            log::debug!("[internal-apps] waft-settings exited: {status}");
                        }
                        Err(e) => {
                            log::warn!("[internal-apps] Failed to wait on waft-settings: {e}");
                        }
                    }
                });
                Ok(())
            }
            Err(e) => {
                log::error!("[internal-apps] Failed to spawn waft-settings: {e}");
                Err(e.into())
            }
        }
    }
}

#[async_trait::async_trait]
impl Plugin for InternalAppsPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        if self.settings_path.is_none() {
            return Vec::new();
        }

        let app = entity::app::App {
            name: "Settings".to_string(),
            icon: "preferences-system-symbolic".to_string(),
            available: true,
            keywords: vec![],
            description: None,
        };

        vec![Entity::new(
            Urn::new("internal-apps", entity::app::ENTITY_TYPE, "waft-settings"),
            entity::app::ENTITY_TYPE,
            &app,
        )]
    }

    async fn handle_action(
        &self,
        _urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        let Some(ref path) = self.settings_path else {
            log::warn!("[internal-apps] action '{action}' ignored: waft-settings not available");
            return Ok(serde_json::Value::Null);
        };
        match action.as_str() {
            "open" => {
                Self::spawn_settings(path, &[],&params)?;
            }
            "open-page" => {
                let page = params
                    .get("page")
                    .and_then(|v| v.as_str())
                    .unwrap_or("bluetooth");
                Self::spawn_settings(path, &["--page", page],&params)?;
            }
            other => {
                log::debug!("[internal-apps] Unknown action: {other}");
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
            name: "internal-apps".to_string(),
            display_name: "Internal Apps".to_string(),
            description: "Provides launchable application entities for internal waft apps"
                .to_string(),
            entity_types: vec![EntityTypeDescription {
                entity_type: entity::app::ENTITY_TYPE.to_string(),
                display_name: "Application".to_string(),
                description: "A launchable application (e.g. waft-settings)".to_string(),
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
                        description: "Themed icon name".to_string(),
                        value_type: PropertyValueType::String,
                    },
                    PropertyDescription {
                        name: "available".to_string(),
                        label: "Available".to_string(),
                        description: "Whether the application binary was found".to_string(),
                        value_type: PropertyValueType::Bool,
                    },
                ],
                actions: vec![
                    ActionDescription {
                        name: "open".to_string(),
                        label: "Open".to_string(),
                        description: "Launch the application".to_string(),
                        params: vec![],
                        params_schema: Some(JsonSchema::object().closed()),
                        result_schema: None,
                        error_codes: vec!["action.execution".to_string()],
                    },
                    ActionDescription {
                        name: "open-page".to_string(),
                        label: "Open Page".to_string(),
                        description: "Launch the application at a specific page".to_string(),
                        params: vec![ActionParamDescription {
                            name: "page".to_string(),
                            label: "Page".to_string(),
                            description: "Page identifier to navigate to".to_string(),
                            required: true,
                            value_type: PropertyValueType::String,
                        }],
                        params_schema: Some(
                            JsonSchema::object()
                                .with_property("page", JsonSchema::string(), true)
                                .closed(),
                        ),
                        result_schema: None,
                        error_codes: vec!["action.execution".to_string()],
                    },
                ],
                data_schema: Some(
                    JsonSchema::object()
                        .with_property("name", JsonSchema::string(), true)
                        .with_property("icon", JsonSchema::string(), true)
                        .with_property("available", JsonSchema::boolean(), true)
                        .closed(),
                ),
            }],
        })
    }
}

/// Built-in entry: identity + async constructor for in-process hosting.
pub fn entry() -> crate::BuiltinEntry {
    crate::BuiltinEntry {
        name: "internal-apps".to_string(),
        entity_types: vec![entity::app::ENTITY_TYPE.to_string()],
        description: "Provides launchable application entities for internal waft apps".to_string(),
        exclusive_actions: vec![],
        build: Arc::new(|_notifier| Box::pin(async move {
            Ok(Box::new(InternalAppsPlugin::new().await) as Box<dyn Plugin>)
        })),
    }
}
