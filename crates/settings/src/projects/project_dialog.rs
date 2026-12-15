//! Dialog for adding or editing a project container entry.
//!
//! Fields: name (slice + dir identifier), optional niri workspace,
//! browser command template, and a free-form environment block
//! (`KEY=VALUE` per line).

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::i18n::t;
use crate::projects::{is_valid_name, ProjectEntry};

type ConfirmedCallback = Rc<RefCell<Option<Box<dyn Fn(ProjectEntry)>>>>;

/// Dialog for creating or editing a project container.
pub struct ProjectDialog {
    dialog: adw::AlertDialog,
    on_confirmed: ConfirmedCallback,
}

impl ProjectDialog {
    /// Create a new project dialog.
    ///
    /// `initial` pre-populates the fields for editing; `taken_names` are
    /// names already used by other entries (save stays disabled while
    /// the name collides).
    pub fn new(initial: Option<&ProjectEntry>, taken_names: &[String]) -> Self {
        let dialog = adw::AlertDialog::builder()
            .heading(t("settings-projects"))
            .close_response("cancel")
            .default_response("save")
            .build();

        dialog.add_response("cancel", &t("notif-cancel"));
        dialog.add_response("save", &t("projects-save"));
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);

        let builder = gtk::Builder::from_resource("/com/waft/settings/project-dialog.ui");
        let content: gtk::Box = builder
            .object("content")
            .expect("project-dialog.ui must contain content");
        let name_row: adw::EntryRow = builder
            .object("name_row")
            .expect("project-dialog.ui must contain name_row");
        let workspace_row: adw::EntryRow = builder
            .object("workspace_row")
            .expect("project-dialog.ui must contain workspace_row");
        let browser_row: adw::EntryRow = builder
            .object("browser_row")
            .expect("project-dialog.ui must contain browser_row");
        let env_hint: gtk::Label = builder
            .object("env_hint")
            .expect("project-dialog.ui must contain env_hint");
        let env_view: gtk::TextView = builder
            .object("env_view")
            .expect("project-dialog.ui must contain env_view");
        name_row.set_title(&t("projects-name"));
        workspace_row.set_title(&t("projects-workspace"));
        browser_row.set_title(&t("projects-browser"));
        env_hint.set_text(&t("projects-env-hint"));

        if let Some(entry) = initial {
            name_row.set_text(&entry.name);
            workspace_row.set_text(entry.workspace.as_deref().unwrap_or(""));
            browser_row.set_text(&entry.browser.join(" "));
            let env_text: String = entry
                .env
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("\n");
            env_view.buffer().set_text(&env_text);
        }

        dialog.set_extra_child(Some(&content));

        let on_confirmed: ConfirmedCallback = Rc::new(RefCell::new(None));

        // Save enabled only with a valid, unused name.
        let name_for_validate = name_row.clone();
        let dialog_for_validate = dialog.clone();
        let taken: Rc<Vec<String>> = Rc::new(taken_names.to_vec());
        let update_sensitivity = move || {
            let name = name_for_validate.text().trim().to_string();
            let valid = is_valid_name(&name) && !taken.contains(&name);
            dialog_for_validate.set_response_enabled("save", valid);
        };
        {
            let update_fn = update_sensitivity.clone();
            name_row.connect_changed(move |_| update_fn());
        }
        update_sensitivity();

        // Wire response
        let name_for_response = name_row.clone();
        let workspace_for_response = workspace_row.clone();
        let browser_for_response = browser_row.clone();
        let env_for_response = env_view.clone();
        let cb = on_confirmed.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "save" {
                let name = name_for_response.text().trim().to_string();
                if !is_valid_name(&name) {
                    return;
                }
                let workspace_text = workspace_for_response.text().trim().to_string();
                let workspace = if workspace_text.is_empty() {
                    None
                } else {
                    Some(workspace_text)
                };
                let browser_text = browser_for_response.text().trim().to_string();
                let browser: Vec<String> = if browser_text.is_empty() {
                    Vec::new()
                } else {
                    crate::startup::entry_dialog::shell_words_split(&browser_text)
                };
                let env = parse_env_lines(&env_text_lines(&env_for_response));
                let entry = ProjectEntry {
                    name,
                    workspace,
                    browser,
                    env,
                };
                if let Some(ref callback) = *cb.borrow() {
                    callback(entry);
                }
            }
        });

        Self {
            dialog,
            on_confirmed,
        }
    }

    /// Register a callback for when the user confirms the dialog.
    pub fn connect_confirmed(&self, cb: impl Fn(ProjectEntry) + 'static) {
        *self.on_confirmed.borrow_mut() = Some(Box::new(cb));
    }

    /// Present the dialog on the given widget.
    pub fn present(&self, parent: &impl IsA<gtk::Widget>) {
        self.dialog.present(Some(parent));
    }
}

/// Read the environment text view as trimmed lines.
fn env_text_lines(view: &gtk::TextView) -> Vec<String> {
    let (start, end) = view.buffer().bounds();
    view.buffer()
        .text(&start, &end, true)
        .to_string()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// Parse `KEY=VALUE` lines; lines without `=` are skipped.
pub fn parse_env_lines(lines: &[String]) -> Vec<(String, String)> {
    lines
        .iter()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            let key = key.trim().to_string();
            if key.is_empty() {
                return None;
            }
            Some((key, value.trim().to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_lines_parse_pairs_and_skip_junk() {
        let lines = vec![
            "MOZ_APP_REMOTINGNAME=waterfox-demo".to_string(),
            "noequals".to_string(),
            " EMPTY_KEY = x ".to_string(),
            "# comment".to_string(),
            "A=".to_string(),
        ];
        let env = parse_env_lines(&lines);
        assert_eq!(
            env,
            vec![
                ("MOZ_APP_REMOTINGNAME".to_string(), "waterfox-demo".to_string()),
                ("EMPTY_KEY".to_string(), "x".to_string()),
                ("A".to_string(), String::new()),
            ]
        );
    }
}
