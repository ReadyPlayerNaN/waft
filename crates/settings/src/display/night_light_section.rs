//! Night light settings section -- smart container.
//!
//! Subscribes to `EntityStore` for `night-light` entity type.
//! Provides toggle, preset selection, and status display.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use waft_client::{EntityActionCallback, EntityStore};

use crate::i18n::t;
use crate::search_index::SearchIndex;
use waft_protocol::Urn;
use waft_protocol::entity::display::{NIGHT_LIGHT_ENTITY_TYPE, NightLight};
use waft_ui_gtk::icons::icon::IconWidget;

/// Smart container for night light settings.
pub struct NightLightSection {
    pub root: adw::PreferencesGroup,
}

impl NightLightSection {
    /// Phase 1: Register static search entries without constructing widgets.
    pub fn register_search(idx: &mut SearchIndex) {
        let page_title = t("settings-appearance");
        let section_title = t("display-night-light");
        idx.add_section_deferred(
            "appearance",
            &page_title,
            &section_title,
            "display-night-light",
        );
        idx.add_input_deferred(
            "appearance",
            &page_title,
            &section_title,
            &t("display-night-light-toggle"),
            "display-night-light-toggle",
        );
        idx.add_input_deferred(
            "appearance",
            &page_title,
            &section_title,
            &t("display-color-preset"),
            "display-color-preset",
        );
    }

    pub fn new(
        entity_store: &Rc<EntityStore>,
        action_callback: &EntityActionCallback,
        search_index: &Rc<RefCell<SearchIndex>>,
        on_navigate: Option<Box<dyn Fn()>>,
    ) -> Self {
        let builder = gtk::Builder::from_resource("/com/waft/settings/display-night-light.ui");
        let group: adw::PreferencesGroup = builder
            .object("root")
            .expect("display-night-light.ui must contain root");
        let toggle_row: adw::SwitchRow = builder
            .object("toggle_row")
            .expect("display-night-light.ui must contain toggle_row");
        let preset_row: adw::ComboRow = builder
            .object("preset_row")
            .expect("display-night-light.ui must contain preset_row");
        let status_row: adw::ActionRow = builder
            .object("status_row")
            .expect("display-night-light.ui must contain status_row");
        let navigation_row: adw::ActionRow = builder
            .object("navigation_row")
            .expect("display-night-light.ui must contain navigation_row");
        let navigation_icon_slot: gtk::Box = builder
            .object("navigation_icon_slot")
            .expect("display-night-light.ui must contain navigation_icon_slot");
        group.set_title(&t("display-night-light"));
        toggle_row.set_title(&t("display-night-light-toggle"));
        let preset_model = gtk::StringList::new(&[]);
        preset_row.set_title(&t("display-color-preset"));
        preset_row.set_model(Some(&preset_model));
        status_row.set_title(&t("display-status"));

        // Navigation link row (only when on_navigate callback is provided)
        if let Some(navigate_fn) = on_navigate {
            navigation_row.set_title(&t("display-night-light-settings"));
            navigation_row.set_visible(true);
            let chevron = IconWidget::from_name("go-next-symbolic", 16);
            navigation_icon_slot.append(chevron.widget());
            let navigate = Rc::new(navigate_fn);
            navigation_row.connect_activated(move |_| navigate());
        }

        // Backfill search entry widgets
        {
            let mut idx = search_index.borrow_mut();
            let section = t("display-night-light");
            idx.backfill_widget("appearance", &section, None, Some(&group));
            idx.backfill_widget(
                "appearance",
                &section,
                Some(&t("display-night-light-toggle")),
                Some(&toggle_row),
            );
            idx.backfill_widget(
                "appearance",
                &section,
                Some(&t("display-color-preset")),
                Some(&preset_row),
            );
        }

        let updating = Rc::new(Cell::new(false));
        let current_urn: Rc<RefCell<Option<Urn>>> = Rc::new(RefCell::new(None));
        let current_presets: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

        // Subscribe to night-light entities
        let reconcile = {
            let store = entity_store.clone();
            let group_ref = group.clone();
            let toggle_ref = toggle_row.clone();
            let preset_row_ref = preset_row.clone();
            let preset_model_ref = preset_model.clone();
            let status_row_ref = status_row.clone();
            let urn_ref = current_urn.clone();
            let presets_ref = current_presets.clone();
            let guard = updating.clone();

            let reconcile: Rc<dyn Fn()> = Rc::new({
                let store = store.clone();
                let group_ref = group_ref.clone();
                let toggle_ref = toggle_ref.clone();
                let preset_row_ref = preset_row_ref.clone();
                let preset_model_ref = preset_model_ref.clone();
                let status_row_ref = status_row_ref.clone();
                let urn_ref = urn_ref.clone();
                let presets_ref = presets_ref.clone();
                let guard = guard.clone();
                move || {
                    let entities: Vec<(Urn, NightLight)> =
                        store.get_entities_typed(NIGHT_LIGHT_ENTITY_TYPE);

                    if let Some((urn, nl)) = entities.first() {
                        guard.set(true);
                        *urn_ref.borrow_mut() = Some(urn.clone());
                        group_ref.set_visible(true);
                        toggle_ref.set_active(nl.active);

                        if let Some(ref period) = nl.period {
                            let label = match period.as_str() {
                                "day" => t("display-day"),
                                "night" => t("display-night"),
                                other => other.to_string(),
                            };
                            toggle_ref.set_subtitle(&label);
                        } else {
                            toggle_ref.set_subtitle("");
                        }

                        let has_presets = !nl.presets.is_empty();
                        preset_row_ref.set_visible(nl.active && has_presets);

                        let prev_presets = presets_ref.borrow();
                        if *prev_presets != nl.presets {
                            drop(prev_presets);
                            let count = preset_model_ref.n_items();
                            if count > 0 {
                                preset_model_ref.splice(0, count, &[] as &[&str]);
                            }
                            preset_model_ref.append(&t("display-default"));
                            for preset in &nl.presets {
                                preset_model_ref.append(preset);
                            }
                            *presets_ref.borrow_mut() = nl.presets.clone();
                        }

                        let selected_idx = match &nl.active_preset {
                            Some(name) => {
                                let presets = presets_ref.borrow();
                                presets
                                    .iter()
                                    .position(|p| p == name)
                                    .map(|i| (i + 1) as u32)
                                    .unwrap_or(0)
                            }
                            None => 0,
                        };
                        preset_row_ref.set_selected(selected_idx);

                        if nl.active {
                            if let Some(ref next) = nl.next_transition {
                                status_row_ref.set_subtitle(next);
                                status_row_ref.set_title(&t("display-next-transition"));
                                status_row_ref.set_visible(true);
                            } else {
                                status_row_ref.set_visible(false);
                            }
                        } else {
                            status_row_ref.set_visible(false);
                        }

                        guard.set(false);
                    } else {
                        *urn_ref.borrow_mut() = None;
                        group_ref.set_visible(false);
                    }
                }
            });

            entity_store.subscribe_type(NIGHT_LIGHT_ENTITY_TYPE, {
                let r = reconcile.clone();
                move || r()
            });
            let initial = reconcile.clone();
            gtk::glib::idle_add_local_once(move || initial());
            reconcile
        };

        let actions = super::action_reconciliation::reconciled_actions(
            entity_store,
            action_callback,
            reconcile,
        );
        {
            let cb = actions.clone();
            let urn_ref = current_urn.clone();
            let guard = updating.clone();
            toggle_row.connect_active_notify(move |_| {
                if guard.get() {
                    return;
                }
                let urn = urn_ref.borrow().clone();
                if let Some(urn) = urn {
                    cb(urn, "toggle".to_string(), serde_json::Value::Null);
                }
            });
        }
        preset_row.connect_selected_notify(move |row| {
            if updating.get() {
                return;
            }
            let idx = row.selected() as usize;
            // Release all RefCell borrows before dispatch: rejection reconciles
            // synchronously and may update both the URN and the preset model.
            let preset_value = if idx == 0 {
                Some("default".to_string())
            } else {
                current_presets.borrow().get(idx - 1).cloned()
            };
            let urn = current_urn.borrow().clone();
            if let (Some(urn), Some(preset_value)) = (urn, preset_value) {
                actions(
                    urn,
                    "select_preset".to_string(),
                    serde_json::Value::String(preset_value),
                );
            }
        });

        Self { root: group }
    }
}
