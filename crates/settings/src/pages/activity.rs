//! Activity tracking settings page.
//!
//! Controls the opt-in activity tracker (`waft-activity-daemon`): enable
//! switch, idle threshold, title logging, retention, and a live status read
//! back. The log data itself never flows through entities; only this status
//! summary does.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::Urn;
use waft_protocol::entity::activity::{ActivityStatus, ACTIVITY_STATUS_ENTITY_TYPE};

use crate::i18n::t;
use crate::search_index::SearchIndex;
use crate::subscription::subscribe_entities;

struct ActivityPageState {
    enabled_row: adw::SwitchRow,
    enabled_updating: Cell<bool>,
    threshold_row: adw::SpinRow,
    threshold_updating: Cell<bool>,
    threshold_pending: Rc<RefCell<Option<gtk::glib::source::SourceId>>>,
    titles_row: adw::SwitchRow,
    titles_updating: Cell<bool>,
    retention_row: adw::SpinRow,
    retention_updating: Cell<bool>,
    retention_pending: Rc<RefCell<Option<gtk::glib::source::SourceId>>>,
    status_label: gtk::Label,
    today_label: gtk::Label,
    status_group: adw::PreferencesGroup,
    work_apps_box: gtk::Box,
    work_app_entry: adw::EntryRow,
    urn: RefCell<Option<Urn>>,
}

/// Settings page for the activity tracking daemon.
pub struct ActivityPage {
    pub root: gtk::Box,
}

impl ActivityPage {
    pub fn register_search(index: &mut SearchIndex) {
        let page_title = t("settings-activity");
        index.add_section_deferred(
            "activity",
            &page_title,
            &t("activity-title"),
            "activity-title",
        );
    }

    pub fn new(
        entity_store: &Rc<EntityStore>,
        action_callback: &EntityActionCallback,
        search_index: &Rc<RefCell<SearchIndex>>,
    ) -> Self {
        let root = crate::page_layout::page_root();

        // Live status group.
        let status_group = adw::PreferencesGroup::builder()
            .title(t("activity-status-group"))
            .build();
        let status_label = gtk::Label::builder().xalign(0.0).selectable(true).build();
        let today_label = gtk::Label::builder().xalign(0.0).selectable(true).build();
        status_group.add(&status_label);
        status_group.add(&today_label);
        root.append(&status_group);

        // Settings group.
        let group = adw::PreferencesGroup::builder()
            .title(t("activity-title"))
            .description(t("activity-description"))
            .build();

        let enabled_row = adw::SwitchRow::builder()
            .title(t("activity-enable"))
            .subtitle(t("activity-enable-description"))
            .build();
        group.add(&enabled_row);

        let threshold_adjustment = gtk::Adjustment::new(300.0, 30.0, 3600.0, 30.0, 60.0, 0.0);
        let threshold_row = adw::SpinRow::new(Some(&threshold_adjustment), 30.0, 0);
        threshold_row.set_title(&t("activity-idle-threshold"));
        threshold_row.set_subtitle(&t("activity-idle-threshold-description"));
        let threshold_suffix = gtk::Label::builder().label("s").margin_end(8).build();
        threshold_row.add_suffix(&threshold_suffix);
        group.add(&threshold_row);

        let titles_row = adw::SwitchRow::builder()
            .title(t("activity-log-titles"))
            .subtitle(t("activity-log-titles-description"))
            .build();
        group.add(&titles_row);

        let retention_adjustment = gtk::Adjustment::new(30.0, 1.0, 3650.0, 1.0, 30.0, 0.0);
        let retention_row = adw::SpinRow::new(Some(&retention_adjustment), 1.0, 0);
        retention_row.set_title(&t("activity-retention"));
        retention_row.set_subtitle(&t("activity-retention-description"));
        let days = t("activity-days");
        let retention_suffix = gtk::Label::builder()
            .label(&days)
            .margin_end(8)
            .build();
        retention_row.add_suffix(&retention_suffix);
        group.add(&retention_row);

        root.append(&group);

        // Work apps group: apps whose tracked time counts as work.
        let work_group = adw::PreferencesGroup::builder()
            .title(t("activity-work-apps-title"))
            .description(t("activity-work-apps-description"))
            .build();
        let work_apps_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        work_group.add(&work_apps_box);
        let work_app_entry = adw::EntryRow::builder()
            .title(t("activity-work-apps-add"))
            .show_apply_button(true)
            .build();
        work_group.add(&work_app_entry);
        root.append(&work_group);

        {
            let mut index = search_index.borrow_mut();
            index.backfill_widget("activity", &t("activity-title"), None, Some(&group));
        }

        let state = Rc::new(ActivityPageState {
            enabled_row,
            enabled_updating: Cell::new(false),
            threshold_row,
            threshold_updating: Cell::new(false),
            threshold_pending: Rc::new(RefCell::new(None)),
            titles_row,
            titles_updating: Cell::new(false),
            retention_row,
            retention_updating: Cell::new(false),
            retention_pending: Rc::new(RefCell::new(None)),
            status_label,
            today_label,
            status_group,
            work_apps_box,
            work_app_entry,
            urn: RefCell::new(None),
        });

        // Enable toggle.
        {
            let state2 = state.clone();
            let callback = action_callback.clone();
            state.enabled_row.connect_active_notify(move |row| {
                let state = &state2;
                if state.enabled_updating.get() {
                    return;
                }
                let Some(urn) = state.urn.borrow().clone() else {
                    return;
                };
                let _ = callback(
                    urn,
                    "set-enabled".to_string(),
                    serde_json::json!({ "enabled": row.is_active() }),
                );
            });
        }

        // Idle threshold (debounced: typing in the entry fires repeatedly).
        {
            let st = state.clone();
            let callback = action_callback.clone();
            state.threshold_row.connect_changed(move |_| {
                let state = &st;
                if state.threshold_updating.get() {
                    return;
                }
                let Some(urn) = state.urn.borrow().clone() else {
                    return;
                };
                let seconds = state.threshold_row.value() as u64;
                let callback = callback.clone();
                schedule_action(
                    &state.threshold_pending,
                    move || {
                        let _ = callback(
                            urn,
                            "set-idle-threshold".to_string(),
                            serde_json::json!({ "seconds": seconds }),
                        );
                    },
                );
            });
        }

        // Log titles toggle.
        {
            let state2 = state.clone();
            let callback = action_callback.clone();
            state.titles_row.connect_active_notify(move |row| {
                let state = &state2;
                if state.titles_updating.get() {
                    return;
                }
                let Some(urn) = state.urn.borrow().clone() else {
                    return;
                };
                let _ = callback(
                    urn,
                    "set-log-titles".to_string(),
                    serde_json::json!({ "log_titles": row.is_active() }),
                );
            });
        }

        // Retention (debounced like the threshold).
        {
            let st = state.clone();
            let callback = action_callback.clone();
            state.retention_row.connect_changed(move |_| {
                let state = &st;
                if state.retention_updating.get() {
                    return;
                }
                let Some(urn) = state.urn.borrow().clone() else {
                    return;
                };
                let days = state.retention_row.value() as u64;
                let callback = callback.clone();
                schedule_action(
                    &state.retention_pending,
                    move || {
                        let _ = callback(
                            urn,
                            "set-retention-days".to_string(),
                            serde_json::json!({ "days": days }),
                        );
                    },
                );
            });
        }

        // Work app entry: submit on Enter or on the built-in apply button.
        fn submit_work_app(
            state: &Rc<ActivityPageState>,
            callback: &EntityActionCallback,
            entry: &adw::EntryRow,
        ) {
            let app_id = entry.text().trim().to_string();
            if app_id.is_empty() {
                return;
            }
            let Some(urn) = state.urn.borrow().clone() else {
                return;
            };
            let _ = callback(
                urn,
                "add-work-app".to_string(),
                serde_json::json!({ "app_id": app_id }),
            );
            entry.set_text("");
        }
        {
            let state2 = state.clone();
            let callback2 = action_callback.clone();
            state.work_app_entry.connect_activate(move |entry| {
                submit_work_app(&state2, &callback2, entry);
            });
            let state2 = state.clone();
            let callback2 = action_callback.clone();
            state.work_app_entry.connect_apply(move |entry| {
                submit_work_app(&state2, &callback2, entry);
            });
        }

        subscribe_entities::<ActivityStatus, _>(entity_store, ACTIVITY_STATUS_ENTITY_TYPE, {
            let state = state.clone();
            let search_index = search_index.clone();
            let action_callback = action_callback.clone();
            move |statuses| {
                reconcile(&state, &statuses, &action_callback, &search_index);
            }
        });

        Self { root }
    }
}

/// Send `callback` after a short debounce, collapsing rapid input bursts.
fn schedule_action(
    pending: &Rc<RefCell<Option<gtk::glib::source::SourceId>>>,
    callback: impl FnOnce() + 'static,
) {
    let pending = pending.clone();
    if let Some(id) = pending.borrow_mut().take() {
        id.remove();
    }
    let pending_for_closure = pending.clone();
    let id = gtk::glib::timeout_add_local_once(
        std::time::Duration::from_millis(400),
        move || {
            *pending_for_closure.borrow_mut() = None;
            callback();
        },
    );
    *pending.borrow_mut() = Some(id);
}

fn format_today(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    if hours > 0 {
        format!("{hours} h {minutes} min")
    } else {
        format!("{minutes} min")
    }
}

fn reconcile(
    state: &Rc<ActivityPageState>,
    statuses: &[(Urn, ActivityStatus)],
    action_callback: &EntityActionCallback,
    search_index: &Rc<RefCell<SearchIndex>>,
) {
    let Some((urn, status)) = statuses.first() else {
        state.enabled_updating.set(true);
        state.enabled_row.set_sensitive(false);
        state.enabled_row.set_active(false);
        state.enabled_updating.set(false);
        state
            .status_label
            .set_text(&t("activity-status-unavailable"));
        return;
    };

    *state.urn.borrow_mut() = Some(urn.clone());

    state.enabled_updating.set(true);
    state.enabled_row.set_sensitive(true);
    state.enabled_row.set_active(status.enabled);
    state.enabled_updating.set(false);

    state.threshold_updating.set(true);
    state.threshold_row.set_value(status.idle_threshold_s as f64);
    state.threshold_updating.set(false);

    state.titles_updating.set(true);
    state.titles_row.set_active(status.log_titles);
    state.titles_updating.set(false);

    state.retention_updating.set(true);
    state.retention_row.set_value(status.retention_days as f64);
    state.retention_updating.set(false);

    // Rebuild the work-app list. Actions only fire from user input, so a
    // wholesale rebuild cannot feed back into the daemon.
    while let Some(child) = state.work_apps_box.first_child() {
        state.work_apps_box.remove(&child);
    }
    for app in &status.work_apps {
        let row = adw::ActionRow::builder().title(app).build();
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "destructive-action"])
            .tooltip_text(t("activity-work-apps-remove"))
            .build();
        let urn = urn.clone();
        let app_id = app.clone();
        let callback = action_callback.clone();
        remove.connect_clicked(move |_| {
            let _ = callback(
                urn.clone(),
                "remove-work-app".to_string(),
                serde_json::json!({ "app_id": app_id }),
            );
        });
        row.add_suffix(&remove);
        state.work_apps_box.append(&row);
    }

    // Live status line.
    let state_text = if status.locked {
        t("activity-status-locked")
    } else if status.idle {
        t("activity-status-idle")
    } else if status.enabled {
        match (&status.current_app_id, &status.current_title) {
            (Some(app), Some(title)) => format!("{app} — {title}"),
            (Some(app), None) => app.clone(),
            _ => t("activity-status-active"),
        }
    } else {
        t("activity-status-not-tracking")
    };
    state.status_label.set_text(&format!("{}: {}", t("activity-status-current"), state_text));
    state.today_label.set_text(&format!(
        "{}: {}",
        t("activity-today"),
        format_today(status.today_active_seconds)
    ));
    state.today_label.set_tooltip_text(Some(&format!(
        "{}: {}",
        t("activity-today-work"),
        format_today(status.today_work_seconds)
    )));

    let page_title = t("settings-activity");
    let section_title = t("activity-title");
    let mut index = search_index.borrow_mut();
    index.remove_entries("activity", &section_title);
    index.add_section(
        "activity",
        &page_title,
        &section_title,
        "activity-title",
        &state.status_group,
    );
}
