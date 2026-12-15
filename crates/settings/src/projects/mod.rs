//! Project container configuration (`[[projects]]` in the main config).

pub mod project_dialog;
pub mod project_row;

use std::path::PathBuf;

use waft_config::{Config, ProjectConfig};

/// One project container entry for the settings editor.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectEntry {
    /// Project identifier: slice `waft-proj-<name>.slice`, data dir
    /// `~/.local/share/waft/projects/<name>`.
    pub name: String,
    /// niri workspace for project windows (opt-in placement).
    pub workspace: Option<String>,
    /// Browser command template with `{data_dir}`/`{config_dir}` tokens.
    pub browser: Vec<String>,
    /// Extra environment for project processes.
    pub env: Vec<(String, String)>,
}

impl From<&ProjectConfig> for ProjectEntry {
    fn from(c: &ProjectConfig) -> Self {
        Self {
            name: c.name.clone(),
            workspace: c.workspace.clone(),
            browser: c.browser.clone(),
            env: c.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        }
    }
}

impl From<ProjectEntry> for ProjectConfig {
    fn from(e: ProjectEntry) -> Self {
        Self {
            name: e.name,
            workspace: e.workspace,
            browser: e.browser,
            env: e.env.into_iter().collect(),
        }
    }
}

impl ProjectEntry {
    /// One-line summary for the row subtitle: browser command plus
    /// optional workspace marker.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.browser.is_empty() {
            parts.push("-".to_string());
        } else {
            parts.push(self.browser.join(" "));
        }
        if let Some(ws) = &self.workspace {
            parts.push(format!("⌂ {ws}"));
        }
        parts.join("  ·  ")
    }
}

/// Location of the waft config file being edited.
pub fn config_file_path() -> PathBuf {
    Config::config_path().unwrap_or_else(|| {
        // No XDG dirs available: fall back to the standard location; the
        // save call will surface a readable error.
        PathBuf::from(
            std::env::var("HOME")
                .map(|h| format!("{h}/.config/waft/config.toml"))
                .unwrap_or_else(|_| "/tmp".to_string()),
        )
    })
}

/// Load project entries from the config file (empty when the file is
/// missing).
pub fn load_projects(path: &std::path::Path) -> Result<Vec<ProjectEntry>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let config = Config::load_from(path);
    Ok(config.projects.iter().map(ProjectEntry::from).collect())
}

/// Persist project entries via `waft_config::save_projects` (comment
/// preserving, creates the file when missing).
pub fn save_projects(
    path: &std::path::Path,
    entries: &[ProjectEntry],
) -> Result<(), String> {
    let configs: Vec<ProjectConfig> = entries.iter().cloned().map(ProjectConfig::from).collect();
    waft_config::save_projects(path, &configs)
}

/// Project names must be usable as systemd slice suffixes and directory
/// names: alphanumeric plus `-`/`_`.
pub fn is_valid_name(name: &str) -> bool {
    // Shared with the CLI validator: a name accepted here must be
    // runnable via `waft project run` (first char alphanumeric etc.).
    waft_config::validate_project_name(name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_validation_rejects_leading_dash_underscore() {
        // Shared with the CLI: must start alphanumeric or `waft project
        // run` would reject what the dialog accepted.
        assert!(!is_valid_name("-demo"));
        assert!(!is_valid_name("_demo"));
    }

    #[test]
    fn name_validation_rejects_slice_foreign_chars() {
        assert!(is_valid_name("demo"));
        assert!(is_valid_name("web-work_1"));
        assert!(!is_valid_name(""));
        assert!(!is_valid_name("has space"));
        assert!(!is_valid_name("no.dot"));
        assert!(!is_valid_name("no/slash"));
    }

    #[test]
    fn entry_roundtrips_through_project_config() {
        let entry = ProjectEntry {
            name: "demo".into(),
            workspace: Some("2".into()),
            browser: vec!["waterfox".into(), "--profile".into(), "{data_dir}".into()],
            env: vec![("MOZ_APP_REMOTINGNAME".into(), "waterfox-demo".into())],
        };
        let config = ProjectConfig::from(entry.clone());
        assert_eq!(config.name, "demo");
        assert_eq!(config.workspace.as_deref(), Some("2"));
        let back = ProjectEntry::from(&config);
        assert_eq!(back, entry);
    }

    #[test]
    fn summary_marks_missing_browser() {
        let entry = ProjectEntry {
            name: "bare".into(),
            workspace: None,
            browser: Vec::new(),
            env: Vec::new(),
        };
        assert_eq!(entry.summary(), "-");
    }
}
