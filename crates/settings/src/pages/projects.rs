//! Projects settings page -- smart container.
//!
//! Edits `[[projects]]` entries in the main waft config via
//! `waft_config::save_projects` (comment preserving).

use std::cell::RefCell;
use std::rc::Rc;

use crate::i18n::{t, t_args};
use crate::projects::project_dialog::ProjectDialog;
use crate::projects::project_row::{ProjectRow, ProjectRowOutput, ProjectRowProps};
use crate::projects::{self, ProjectEntry};
use crate::search_index::SearchIndex;
use adw::prelude::*;
use gtk::{gio, glib};

/// Smart container for the Projects settings page.
pub struct ProjectsPage {
    pub root: gtk::Box,
}

/// Internal mutable state for the Projects page.
struct ProjectsPageState {
    entries: Vec<ProjectEntry>,
    rows: Vec<ProjectRow>,
    list_box: gtk::ListBox,
    empty_state: adw::StatusPage,
    group: adw::PreferencesGroup,
    error_state: adw::StatusPage,
    /// Inline save-failure feedback (disk full, permissions, …). A silent
    /// `log::error!` left the user believing edits had persisted.
    save_error: adw::Banner,
}

impl ProjectsPage {
    /// Phase 1: Register static search entries without constructing widgets.
    pub fn register_search(idx: &mut SearchIndex) {
        let page_title = t("settings-projects");
        idx.add_section_deferred(
            "projects",
            &page_title,
            &t("projects-list"),
            "projects-list",
        );
    }

    pub fn new(search_index: &Rc<RefCell<SearchIndex>>) -> Self {
        let root = crate::page_layout::page_root();

        let error_state = adw::StatusPage::builder()
            .icon_name("dialog-error-symbolic")
            .title(t("projects-parse-error"))
            .visible(false)
            .build();
        root.append(&error_state);

        let save_error = adw::Banner::builder().revealed(false).build();
        save_error.connect_button_clicked(|banner| banner.set_revealed(false));
        root.append(&save_error);

        let empty_state = adw::StatusPage::builder()
            .icon_name("folder-open-symbolic")
            .title(t("projects-no-entries"))
            .visible(false)
            .build();
        root.append(&empty_state);

        let group = adw::PreferencesGroup::builder()
            .title(t("projects-list"))
            .description(t("projects-workspace-help"))
            .visible(false)
            .build();

        let list_box = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        group.add(&list_box);
        root.append(&group);

        // Add button
        let add_button = gtk::Button::builder()
            .label(t("projects-add"))
            .css_classes(["suggested-action"])
            .halign(gtk::Align::Start)
            .build();
        root.append(&add_button);

        // Backfill search entry widgets
        {
            let mut idx = search_index.borrow_mut();
            idx.backfill_widget("projects", &t("projects-list"), None, Some(&group));
        }

        let config_path = projects::config_file_path();

        // Load initial entries
        let (initial_entries, parse_error) = match projects::load_projects(&config_path) {
            Ok(entries) => (entries, false),
            Err(e) => {
                log::error!("[projects] Failed to load config: {e}");
                error_state.set_description(Some(&e));
                (Vec::new(), true)
            }
        };

        let state = Rc::new(RefCell::new(ProjectsPageState {
            entries: Vec::new(),
            rows: Vec::new(),
            list_box,
            empty_state,
            group,
            error_state,
            save_error,
        }));

        if parse_error {
            state.borrow().error_state.set_visible(true);
            add_button.set_sensitive(false);
        } else {
            Self::reconcile_entries(&state, &initial_entries, &config_path, &root);
        }

        // Wire add button
        {
            let state = state.clone();
            let config_path = config_path.clone();
            let root_ref = root.clone();
            add_button.connect_clicked(move |btn| {
                let taken: Vec<String> = state
                    .borrow()
                    .entries
                    .iter()
                    .map(|e| e.name.clone())
                    .collect();
                let dialog = ProjectDialog::new(None, &taken);
                let state = state.clone();
                let config_path = config_path.clone();
                let root_ref = root_ref.clone();
                dialog.connect_confirmed(move |entry| {
                    let mut s = state.borrow_mut();
                    s.entries.push(entry);
                    let entries = s.entries.clone();
                    drop(s);
                    Self::save_and_reconcile(&state, &entries, &config_path, &root_ref);
                });
                dialog.present(btn);
            });
        }

        Self { root }
    }

    fn reconcile_entries(
        state: &Rc<RefCell<ProjectsPageState>>,
        entries: &[ProjectEntry],
        config_path: &std::path::Path,
        root: &gtk::Box,
    ) {
        let mut s = state.borrow_mut();

        // Clear existing rows
        for row in &s.rows {
            s.list_box.remove(&row.widget());
        }
        s.rows.clear();
        s.entries = entries.to_vec();

        // Build new rows
        for (idx, entry) in entries.iter().enumerate() {
            let props = ProjectRowProps {
                name: entry.name.clone(),
                summary: entry.summary(),
            };
            let row = ProjectRow::build(&props);

            let state_for_output = state.clone();
            let config_path = config_path.to_path_buf();
            let root_ref = root.clone();
            let name = entry.name.clone();
            row.connect_output(move |output| match output {
                ProjectRowOutput::Open(button) => {
                    let banner = state_for_output.borrow().save_error.clone();
                    Self::open_workspace(&name, &config_path, button, banner);
                }
                ProjectRowOutput::Edit => {
                    let s = state_for_output.borrow();
                    let current_entry = match s.entries.get(idx) {
                        Some(e) => e.clone(),
                        None => return,
                    };
                    let taken: Vec<String> = s
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i != idx)
                        .map(|(_, e)| e.name.clone())
                        .collect();
                    drop(s);

                    let dialog = ProjectDialog::new(Some(&current_entry), &taken);
                    let state = state_for_output.clone();
                    let config_path = config_path.clone();
                    let root_for_confirm = root_ref.clone();
                    dialog.connect_confirmed(move |updated_entry| {
                        let mut s = state.borrow_mut();
                        if idx < s.entries.len() {
                            s.entries[idx] = updated_entry;
                        }
                        let entries = s.entries.clone();
                        drop(s);
                        Self::save_and_reconcile(&state, &entries, &config_path, &root_for_confirm);
                    });
                    dialog.present(&root_ref);
                }
                ProjectRowOutput::Delete => {
                    // Confirmation first: the entry (browser/env/workspace
                    // setup) is config-only and hard to reconstruct; DB
                    // history keeps its rows either way.
                    let name = {
                        let s = state_for_output.borrow();
                        s.entries.get(idx).map(|e| e.name.clone())
                    };
                    let Some(name) = name else {
                        return;
                    };
                    let dialog = adw::AlertDialog::builder()
                        .heading(t("projects-delete-confirm-title"))
                        .body(t_args("projects-delete-confirm-body", &[("name", &name)]))
                        .close_response("cancel")
                        .default_response("cancel")
                        .build();
                    dialog.add_response("cancel", &t("notif-cancel"));
                    dialog.add_response("delete", &t("projects-delete"));
                    dialog.set_response_appearance(
                        "delete",
                        adw::ResponseAppearance::Destructive,
                    );
                    let state_for_confirm = state_for_output.clone();
                    let config_path = config_path.clone();
                    let root_for_confirm = root_ref.clone();
                    dialog.connect_response(None, move |_, response| {
                        if response != "delete" {
                            return;
                        }
                        let mut s = state_for_confirm.borrow_mut();
                        if idx < s.entries.len() {
                            s.entries.remove(idx);
                        }
                        let entries = s.entries.clone();
                        drop(s);
                        Self::save_and_reconcile(
                            &state_for_confirm,
                            &entries,
                            &config_path,
                            &root_for_confirm,
                        );
                    });
                    dialog.present(Some(&root_ref));
                }
            });

            s.list_box.append(&row.widget());
            s.rows.push(row);
        }

        // Toggle empty state
        let has_entries = !entries.is_empty();
        s.group.set_visible(has_entries);
        s.empty_state.set_visible(!has_entries);
        s.error_state.set_visible(false);
    }

    fn open_workspace(name: &str, config_path: &std::path::Path, button: gtk::Button, banner: adw::Banner) {
        button.set_sensitive(false);
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::STDERR_PIPE);
        launcher.setenv("WAFT_CONFIG_PATH", config_path, true);
        let process = launcher.spawn(&["waft".as_ref(), "project".as_ref(), "activate".as_ref(), name.as_ref()]);
        glib::spawn_future_local(async move {
            let result = match process {
                Ok(process) => match process.communicate_utf8_future(None).await {
                    Ok(_) if process.is_successful() => Ok(()),
                    Ok((_, stderr)) => Err(stderr.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty())
                        .unwrap_or_else(|| t("projects-open-process-failed"))),
                    Err(e) => Err(e.to_string()),
                },
                Err(e) => Err(e.to_string()),
            };
            button.set_sensitive(true);
            if let Err(error) = result {
                log::warn!("[projects] Open Project failed: {error}");
                banner.set_title(&t_args("projects-open-failed", &[("error", &error)]));
                banner.set_revealed(true);
            }
        });
    }

    fn save_and_reconcile(
        state: &Rc<RefCell<ProjectsPageState>>,
        entries: &[ProjectEntry],
        config_path: &std::path::Path,
        root: &gtk::Box,
    ) {
        if let Err(e) = projects::save_projects(config_path, entries) {
            log::error!("[projects] Failed to save config: {e}");
            // Surface the failure inline; the in-memory rows keep the
            // unsaved state visible instead of pretending it persisted.
            let banner = state.borrow().save_error.clone();
            banner.set_title(&t_args("projects-save-failed", &[("error", &e)]));
            banner.set_revealed(true);
            return;
        }
        Self::reconcile_entries(state, entries, config_path, root);
    }
}
