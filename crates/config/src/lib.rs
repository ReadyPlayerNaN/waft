//! Application configuration.
//!
//! Loads configuration from `~/.config/waft/config.toml`.
//! Each plugin defines and parses its own configuration shape.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Position for toast notification overlay.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ToastPosition {
    TopLeft,
    #[default]
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl ToastPosition {
    /// Layer-shell edge anchors: (top, bottom, left, right).
    pub fn anchors(&self) -> (bool, bool, bool, bool) {
        match self {
            Self::TopLeft => (true, false, true, false),
            Self::TopCenter => (true, false, false, false),
            Self::TopRight => (true, false, false, true),
            Self::BottomLeft => (false, true, true, false),
            Self::BottomCenter => (false, true, false, false),
            Self::BottomRight => (false, true, false, true),
        }
    }

    /// Whether newest toasts should appear closest to the anchored screen edge.
    /// Top positions: newest on top (prepend). Bottom positions: newest on bottom (append).
    pub fn newest_on_top(&self) -> bool {
        matches!(self, Self::TopLeft | Self::TopCenter | Self::TopRight)
    }
}

/// Toast overlay configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ToastsConfig {
    pub position: ToastPosition,
    pub clear_on_overview_open: bool,
}

impl Default for ToastsConfig {
    fn default() -> Self {
        Self {
            position: ToastPosition::default(),
            clear_on_overview_open: true,
        }
    }
}

/// System-wide daemon configuration.
///
/// Controls how plugins interact with daemon processes.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SystemConfig {
    /// Daemon mode: "disabled" | "opt-in" | "opt-out" | "required"
    ///
    /// - "disabled": No plugins use daemon mode
    /// - "opt-in": Plugins must explicitly enable daemon mode (default)
    /// - "opt-out": Plugins use daemon mode unless explicitly disabled
    /// - "required": All plugins must use daemon mode
    pub daemon_mode: String,
}

impl Default for SystemConfig {
    fn default() -> Self {
        Self {
            daemon_mode: "opt-in".to_string(),
        }
    }
}

/// Raw plugin configuration entry from TOML.
#[derive(Debug, Clone, Deserialize)]
pub struct PluginConfigEntry {
    pub id: String,
    /// Override system daemon_mode for this plugin.
    ///
    /// - `None`: Use system default
    /// - `Some(true)`: Force daemon mode
    /// - `Some(false)`: Force in-process mode
    #[serde(default)]
    pub use_daemon: Option<bool>,
    #[serde(flatten)]
    pub settings: toml::Table,
}

/// Launcher application configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LauncherConfig {
    /// Boost recently/frequently used apps in search results.
    pub rank_by_usage: bool,
    /// Maximum number of search results to show.
    pub max_results: usize,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            rank_by_usage: true,
            max_results: 20,
        }
    }
}

/// A project: applications launched inside a project container share a
/// systemd slice (attribution truth), isolated XDG base dirs and PATH
/// shims. See docs/plans/project-context-plan.md.
#[derive(Debug, Clone, Deserialize, Serialize, Default, PartialEq)]
pub struct ProjectConfig {
    /// Project identifier (slice `waft-proj-<name>.slice`, dirs under
    /// `~/.local/share/waft/projects/<name>`). Alphanumeric plus `-`/`_`.
    pub name: String,
    /// niri workspace the project's windows land in. When set, `waft
    /// project run` focuses this workspace right before spawning, so new
    /// project windows appear there. `None` = no placement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Browser command template used by the project's `xdg-open` shim.
    /// `{data_dir}`/`{config_dir}` placeholders expand to the project's
    /// isolated directories. Empty = links resolve to the global default.
    #[serde(default)]
    pub browser: Vec<String>,
    /// Extra environment for every process in the project
    /// (e.g. `MOZ_APP_REMOTINGNAME = "waterfox-demo"`).
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

impl ProjectConfig {
    /// systemd slice name for this project.
    pub fn slice(&self) -> String {
        format!("waft-proj-{}.slice", self.name)
    }

    /// Base directory for the project's runtime state (bin shims,
    /// redirected XDG dirs) under the waft data dir.
    pub fn base_dir(&self) -> Option<std::path::PathBuf> {
        dirs::data_dir().map(|d| d.join("waft").join("projects").join(&self.name))
    }
}

/// Top-level configuration.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    #[serde(default)]
    pub system: SystemConfig,
    #[serde(default)]
    pub toasts: ToastsConfig,
    #[serde(default)]
    pub plugins: Vec<PluginConfigEntry>,
    #[serde(default)]
    pub launcher: LauncherConfig,
    #[serde(default)]
    pub projects: Vec<ProjectConfig>,
}

fn legacy_plugin_alias(plugin_id: &str) -> Option<&'static str> {
    match plugin_id {
        "power" => Some("battery"),
        _ => None,
    }
}

impl Config {
    /// Get the configuration file path.
    ///
    /// `WAFT_CONFIG_PATH` overrides the default location: project
    /// processes run with a redirected `XDG_CONFIG_HOME`, so the shim
    /// entrypoints (`project open`/`exec`) must still find the original
    /// config.
    pub fn config_path() -> Option<PathBuf> {
        if let Some(p) =
            std::env::var("WAFT_CONFIG_PATH").ok().filter(|p| !p.is_empty())
        {
            return Some(PathBuf::from(p));
        }
        dirs::config_dir().map(|d| d.join("waft").join("config.toml"))
    }

    /// Load configuration from file, or return default if not found.
    pub fn load() -> Self {
        Self::config_path()
            .filter(|p| p.exists())
            .and_then(|p| std::fs::read_to_string(&p).ok())
            .and_then(|c| toml::from_str(&c).ok())
            .unwrap_or_default()
    }

    /// Load configuration from an explicit path (tests, settings editor).
    pub fn load_from(path: &std::path::Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|c| toml::from_str(&c).ok())
            .unwrap_or_default()
    }

    /// Get settings for a specific plugin by ID.
    pub fn get_plugin_settings(&self, plugin_id: &str) -> Option<&toml::Table> {
        self.plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .or_else(|| {
                legacy_plugin_alias(plugin_id)
                    .and_then(|legacy_id| self.plugins.iter().find(|p| p.id == legacy_id))
            })
            .map(|p| &p.settings)
    }

    /// Check if a plugin is enabled (listed in config).
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        self.plugins.iter().any(|p| p.id == plugin_id)
            || legacy_plugin_alias(plugin_id)
                .is_some_and(|legacy_id| self.plugins.iter().any(|p| p.id == legacy_id))
    }
}

/// Replace the `[[projects]]` section in the config file, preserving
/// every other table, key ordering and comment (toml_edit round-trip).
/// Missing file is created with just the projects section. Returns the
/// human-readable error message on failure.
/// Validate a project name: ASCII alphanumeric plus `-`/`_`, starting
/// with an alphanumeric. Single source of truth shared by the `waft`
/// CLI (slice names, shell quoting) and the settings Projects page —
/// the two used to diverge and the settings dialog accepted names the
/// CLI then rejected.
pub fn validate_project_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid project name {name:?}: use ASCII letters, digits, '-' or '_' \
             (starting with a letter or digit)"
        ))
    }
}

/// Atomic file replace: write to a sibling temp file, restore the
/// original's permissions, then rename over the target. A plain
/// truncate-write leaves a corrupt file behind if the process dies
/// mid-write; every config writer must go through this.
pub fn atomic_write(path: &std::path::Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("write {tmp:?}: {e}"))?;
    if let Ok(meta) = std::fs::metadata(path) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(
            &tmp,
            std::fs::Permissions::from_mode(meta.permissions().mode()),
        );
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("replace {path:?}: {e}"))
}

pub fn save_projects(path: &std::path::Path, projects: &[ProjectConfig]) -> Result<(), String> {
    use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, Value};

    let mut doc = match std::fs::read_to_string(path) {
        Ok(text) => text
            .parse::<DocumentMut>()
            .map_err(|e| format!("parse {path:?}: {e}"))?,
        Err(_) => DocumentMut::new(),
    };

    let mut array = ArrayOfTables::new();
    for project in projects {
        let mut table = Table::new();
        table.insert("name", Item::Value(Value::from(project.name.as_str())));
        if let Some(workspace) = &project.workspace {
            table.insert("workspace", Item::Value(Value::from(workspace.as_str())));
        }
        if !project.browser.is_empty() {
            let mut browser = toml_edit::Array::new();
            for arg in &project.browser {
                browser.push(arg.as_str());
            }
            table.insert("browser", Item::Value(Value::Array(browser)));
        }
        if !project.env.is_empty() {
            let mut env = Table::new();
            env.set_implicit(true);
            for (key, value) in &project.env {
                env.insert(key, Item::Value(Value::from(value.as_str())));
            }
            table.insert("env", Item::Table(env));
        }
        array.push(table);
    }
    doc["projects"] = Item::ArrayOfTables(array);

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create dir {parent:?}: {e}"))?;
    }
    atomic_write(path, &doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_project_name_matches_cli_rules() {
        assert!(validate_project_name("demo").is_ok());
        assert!(validate_project_name("a1-b_c").is_ok());
        // Must start with a letter/digit (lands in systemd slice names).
        assert!(validate_project_name("-demo").is_err());
        assert!(validate_project_name("_demo").is_err());
        assert!(validate_project_name("").is_err());
        assert!(validate_project_name("demo Projekt").is_err());
        assert!(validate_project_name("demoč").is_err());
    }

    #[test]
    fn save_projects_replaces_atomically_without_tmp_leftover() {
        let dir = std::env::temp_dir().join(format!("waft-config-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[launcher]\nrank_by_usage = false\n").expect("seed");
        save_projects(&path, &[ProjectConfig {
            name: "demo".into(),
            workspace: None,
            browser: vec![],
            env: Default::default(),
        }])
        .expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("[[projects]]") && text.contains("demo"));
        assert!(text.contains("rank_by_usage"));
        // Temp file consumed by the rename.
        assert!(!path.with_extension("toml.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_projects_preserves_other_content() {
        let dir = std::env::temp_dir().join(format!("waft-config-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "# my comment\n[launcher]\nrank_by_usage = false\n\n[[projects]]\nname = \"old\"\n",
        )
        .expect("seed");

        let projects = vec![
            ProjectConfig {
                name: "demo".into(),
                workspace: Some("proj/demo".into()),
                browser: vec!["waterfox".into(), "--profile".into(), "{data_dir}/wf".into()],
                env: [("MOZ_APP_REMOTINGNAME".to_string(), "waterfox-demo".to_string())]
                    .into_iter()
                    .collect(),
            },
            ProjectConfig {
                name: "minimal".into(),
                ..Default::default()
            },
        ];
        save_projects(&path, &projects).expect("save");

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("# my comment"), "comment preserved");
        assert!(text.contains("[launcher]"), "other table preserved");
        assert!(text.contains("rank_by_usage = false"));
        assert!(!text.contains("name = \"old\""), "old project replaced");
        assert!(text.contains("workspace = \"proj/demo\""));
        assert!(text.contains("{data_dir}/wf"));

        // The result must still parse through the regular loader.
        let config = Config::load_from(&path);
        assert_eq!(config.projects.len(), 2);
        assert_eq!(config.projects[0].name, "demo");
        assert_eq!(
            config.projects[0].workspace.as_deref(),
            Some("proj/demo")
        );
        assert_eq!(config.projects[0].env["MOZ_APP_REMOTINGNAME"], "waterfox-demo");
        assert_eq!(config.projects[1].name, "minimal");
        assert_eq!(config.projects[1].workspace, None);

        std::fs::remove_dir_all(&dir).ok();
    }

    fn create_test_config() -> Config {
        let mut settings1 = toml::Table::new();
        settings1.insert("enabled".to_string(), toml::Value::Boolean(true));
        settings1.insert("interval".to_string(), toml::Value::Integer(30));

        let mut settings2 = toml::Table::new();
        settings2.insert("theme".to_string(), toml::Value::String("dark".to_string()));

        Config {
            system: SystemConfig::default(),
            toasts: ToastsConfig::default(),
            launcher: LauncherConfig::default(),
            projects: Vec::new(),
            plugins: vec![
                PluginConfigEntry {
                    id: "clock".to_string(),
                    use_daemon: None,
                    settings: settings1,
                },
                PluginConfigEntry {
                    id: "weather".to_string(),
                    use_daemon: None,
                    settings: settings2,
                },
            ],
        }
    }

    #[test]
    fn test_get_plugin_settings_returns_settings_for_existing_plugin() {
        let config = create_test_config();
        let settings = config.get_plugin_settings("clock");

        assert!(settings.is_some());
        let settings = settings.expect("expected value");
        assert_eq!(settings.get("enabled"), Some(&toml::Value::Boolean(true)));
        assert_eq!(settings.get("interval"), Some(&toml::Value::Integer(30)));
    }

    #[test]
    fn test_get_plugin_settings_returns_none_for_nonexistent_plugin() {
        let config = create_test_config();
        let settings = config.get_plugin_settings("nonexistent");

        assert!(settings.is_none());
    }

    #[test]
    fn test_is_plugin_enabled_returns_true_for_listed_plugin() {
        let config = create_test_config();

        assert!(config.is_plugin_enabled("clock"));
        assert!(config.is_plugin_enabled("weather"));
    }

    #[test]
    fn test_is_plugin_enabled_returns_false_for_unlisted_plugin() {
        let config = create_test_config();

        assert!(!config.is_plugin_enabled("battery"));
        assert!(!config.is_plugin_enabled(""));
    }

    #[test]
    fn test_default_config_has_no_plugins() {
        let config = Config::default();

        assert!(config.plugins.is_empty());
        assert!(!config.is_plugin_enabled("anything"));
    }

    #[test]
    fn test_config_path_returns_some() {
        // config_path depends on dirs crate, but should return Some in most environments
        let path = Config::config_path();
        // We can't assert the exact path, but if it returns Some, it should end with config.toml
        if let Some(p) = path {
            assert!(p.ends_with("config.toml"));
            assert!(p.to_string_lossy().contains("waft"));
        }
    }

    #[test]
    fn test_default_system_config_uses_opt_in() {
        let config = SystemConfig::default();
        assert_eq!(config.daemon_mode, "opt-in");
    }

    #[test]
    fn test_default_config_has_default_system_config() {
        let config = Config::default();
        assert_eq!(config.system.daemon_mode, "opt-in");
    }

    #[test]
    fn test_plugin_use_daemon_defaults_to_none() {
        let config = create_test_config();
        let clock = config
            .plugins
            .iter()
            .find(|p| p.id == "clock")
            .expect("expected value");
        assert_eq!(clock.use_daemon, None);
    }

    #[test]
    fn test_parse_config_with_daemon_settings() {
        let toml = r#"
[system]
daemon_mode = "opt-out"

[[plugins]]
id = "clock"
use_daemon = true

[[plugins]]
id = "weather"
use_daemon = false

[[plugins]]
id = "battery"
        "#;

        let config: Config = toml::from_str(toml).expect("Failed to parse config");
        assert_eq!(config.system.daemon_mode, "opt-out");

        let clock = config
            .plugins
            .iter()
            .find(|p| p.id == "clock")
            .expect("expected value");
        assert_eq!(clock.use_daemon, Some(true));

        let weather = config
            .plugins
            .iter()
            .find(|p| p.id == "weather")
            .expect("expected value");
        assert_eq!(weather.use_daemon, Some(false));

        let battery = config
            .plugins
            .iter()
            .find(|p| p.id == "battery")
            .expect("expected value");
        assert_eq!(battery.use_daemon, None);
    }

    #[test]
    fn legacy_battery_plugin_id_matches_power_settings_lookup() {
        let mut settings = toml::Table::new();
        settings.insert(
            "driver".to_string(),
            toml::Value::String("upower".to_string()),
        );

        let config = Config {
            system: SystemConfig::default(),
            toasts: ToastsConfig::default(),
            launcher: LauncherConfig::default(),
            projects: Vec::new(),
            plugins: vec![PluginConfigEntry {
                id: "battery".to_string(),
                use_daemon: Some(true),
                settings,
            }],
        };

        let settings = config
            .get_plugin_settings("power")
            .expect("power should resolve legacy battery config");
        assert_eq!(
            settings.get("driver"),
            Some(&toml::Value::String("upower".to_string()))
        );
        assert!(config.is_plugin_enabled("power"));
    }

    #[test]
    fn direct_power_plugin_id_still_matches_normally() {
        let config = Config {
            system: SystemConfig::default(),
            toasts: ToastsConfig::default(),
            launcher: LauncherConfig::default(),
            projects: Vec::new(),
            plugins: vec![PluginConfigEntry {
                id: "power".to_string(),
                use_daemon: None,
                settings: toml::Table::new(),
            }],
        };

        assert!(config.get_plugin_settings("power").is_some());
        assert!(config.is_plugin_enabled("power"));
    }

    #[test]
    fn direct_power_config_wins_over_legacy_battery_alias() {
        let mut legacy_settings = toml::Table::new();
        legacy_settings.insert(
            "driver".to_string(),
            toml::Value::String("legacy-upower".to_string()),
        );

        let mut power_settings = toml::Table::new();
        power_settings.insert(
            "driver".to_string(),
            toml::Value::String("power-profiles-daemon".to_string()),
        );

        let config = Config {
            system: SystemConfig::default(),
            toasts: ToastsConfig::default(),
            launcher: LauncherConfig::default(),
            projects: Vec::new(),
            plugins: vec![
                PluginConfigEntry {
                    id: "battery".to_string(),
                    use_daemon: Some(true),
                    settings: legacy_settings,
                },
                PluginConfigEntry {
                    id: "power".to_string(),
                    use_daemon: Some(true),
                    settings: power_settings,
                },
            ],
        };

        let settings = config
            .get_plugin_settings("power")
            .expect("power should prefer direct config over legacy alias");
        assert_eq!(
            settings.get("driver"),
            Some(&toml::Value::String("power-profiles-daemon".to_string()))
        );
        assert!(config.is_plugin_enabled("power"));
        assert!(config.is_plugin_enabled("battery"));
    }

    #[test]
    fn test_toast_config_defaults() {
        let config = Config::default();
        assert_eq!(config.toasts.position, ToastPosition::TopCenter);
        assert!(config.toasts.clear_on_overview_open);
    }

    #[test]
    fn test_parse_toast_position_top_right() {
        let toml = r#"
[toasts]
position = "top-right"
"#;
        let config: Config = toml::from_str(toml).expect("Failed to parse");
        assert_eq!(config.toasts.position, ToastPosition::TopRight);
    }

    #[test]
    fn test_parse_toast_position_bottom_left() {
        let toml = r#"
[toasts]
position = "bottom-left"
"#;
        let config: Config = toml::from_str(toml).expect("Failed to parse");
        assert_eq!(config.toasts.position, ToastPosition::BottomLeft);
    }

    #[test]
    fn test_parse_toast_position_all_variants() {
        for (input, expected) in [
            ("top-left", ToastPosition::TopLeft),
            ("top-center", ToastPosition::TopCenter),
            ("top-right", ToastPosition::TopRight),
            ("bottom-left", ToastPosition::BottomLeft),
            ("bottom-center", ToastPosition::BottomCenter),
            ("bottom-right", ToastPosition::BottomRight),
        ] {
            let toml = format!("[toasts]\nposition = \"{input}\"");
            let config: Config = toml::from_str(&toml).expect("Failed to parse");
            assert_eq!(config.toasts.position, expected, "Failed for {input}");
        }
    }

    #[test]
    fn test_config_without_toasts_section_uses_defaults() {
        let toml = r#"
[system]
daemon_mode = "opt-in"
"#;
        let config: Config = toml::from_str(toml).expect("Failed to parse");
        assert_eq!(config.toasts.position, ToastPosition::TopCenter);
        assert!(config.toasts.clear_on_overview_open);
    }

    #[test]
    fn test_toast_position_anchors() {
        assert_eq!(ToastPosition::TopLeft.anchors(), (true, false, true, false));
        assert_eq!(
            ToastPosition::TopCenter.anchors(),
            (true, false, false, false)
        );
        assert_eq!(
            ToastPosition::TopRight.anchors(),
            (true, false, false, true)
        );
        assert_eq!(
            ToastPosition::BottomLeft.anchors(),
            (false, true, true, false)
        );
        assert_eq!(
            ToastPosition::BottomCenter.anchors(),
            (false, true, false, false)
        );
        assert_eq!(
            ToastPosition::BottomRight.anchors(),
            (false, true, false, true)
        );
    }

    #[test]
    fn test_toast_position_newest_on_top() {
        assert!(ToastPosition::TopLeft.newest_on_top());
        assert!(ToastPosition::TopCenter.newest_on_top());
        assert!(ToastPosition::TopRight.newest_on_top());
        assert!(!ToastPosition::BottomLeft.newest_on_top());
        assert!(!ToastPosition::BottomCenter.newest_on_top());
        assert!(!ToastPosition::BottomRight.newest_on_top());
    }

    #[test]
    fn test_parse_toast_clear_on_overview_open_defaults_true() {
        let config: Config =
            toml::from_str("[toasts]\nposition = \"top-center\"\n").expect("expected value");
        assert!(config.toasts.clear_on_overview_open);
    }

    #[test]
    fn test_parse_toast_clear_on_overview_open_false() {
        let config: Config = toml::from_str(
            r#"
            [toasts]
            clear_on_overview_open = false
        "#,
        )
        .expect("expected value");
        assert!(!config.toasts.clear_on_overview_open);
    }

    #[test]
    fn launcher_config_defaults() {
        let config: Config = toml::from_str("").expect("expected value");
        assert!(config.launcher.rank_by_usage);
        assert_eq!(config.launcher.max_results, 20);
    }

    #[test]
    fn launcher_config_from_toml() {
        let config: Config = toml::from_str(
            r#"
            [launcher]
            rank_by_usage = false
            max_results = 10
        "#,
        )
        .expect("expected value");
        assert!(!config.launcher.rank_by_usage);
        assert_eq!(config.launcher.max_results, 10);
    }
}
