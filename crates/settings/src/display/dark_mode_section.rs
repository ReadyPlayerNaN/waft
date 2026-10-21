//! Dark mode settings section -- smart container.
//!
//! Subscribes to `EntityStore` for `dark-mode` entity type.
//! Provides a single toggle switch.

use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use waft_client::{EntityActionCallback, EntityStore};
use waft_ui_gtk::icons::icon::IconWidget;

use crate::i18n::t;
use crate::search_index::SearchIndex;
use waft_protocol::Urn;
use waft_protocol::entity::display::{DARK_MODE_ENTITY_TYPE, DarkMode};

/// Smart container for dark mode settings.
pub struct DarkModeSection {
    pub root: adw::PreferencesGroup,
}

impl DarkModeSection {
    /// Phase 1: Register static search entries without constructing widgets.
    pub fn register_search(idx: &mut SearchIndex) {
        let page_title = t("settings-appearance");
        let section_title = t("display-appearance");
        idx.add_section_deferred(
            "appearance",
            &page_title,
            &section_title,
            "display-appearance",
        );
        idx.add_input_deferred(
            "appearance",
            &page_title,
            &section_title,
            &t("display-dark-mode"),
            "display-dark-mode",
        );
        idx.add_input_deferred(
            "appearance",
            &page_title,
            &section_title,
            &t("display-dark-mode-settings"),
            "display-dark-mode-settings",
        );
    }

    pub fn new(
        entity_store: &Rc<EntityStore>,
        action_callback: &EntityActionCallback,
        search_index: &Rc<RefCell<SearchIndex>>,
        on_navigate: Option<Box<dyn Fn()>>,
    ) -> Self {
        let builder =
            gtk::Builder::from_resource("/com/waft/settings/display-toggle-navigation.ui");
        let group: adw::PreferencesGroup = builder
            .object("root")
            .expect("display-toggle-navigation.ui must contain root");
        let toggle_row: adw::SwitchRow = builder
            .object("toggle_row")
            .expect("display-toggle-navigation.ui must contain toggle_row");
        let navigation_row: adw::ActionRow = builder
            .object("navigation_row")
            .expect("display-toggle-navigation.ui must contain navigation_row");
        let navigation_icon_slot: gtk::Box = builder
            .object("navigation_icon_slot")
            .expect("display-toggle-navigation.ui must contain navigation_icon_slot");
        group.set_title(&t("display-appearance"));
        toggle_row.set_title(&t("display-dark-mode"));

        let nav_row = if let Some(navigate_fn) = on_navigate {
            navigation_row.set_title(&t("display-dark-mode-settings"));
            navigation_row.set_visible(true);
            let chevron = IconWidget::from_name("go-next-symbolic", 16);
            navigation_icon_slot.append(chevron.widget());
            let navigate = Rc::new(navigate_fn);
            navigation_row.connect_activated(move |_| navigate());
            Some(navigation_row)
        } else {
            None
        };

        let updating = Rc::new(Cell::new(false));
        let current_urn: Rc<RefCell<Option<Urn>>> = Rc::new(RefCell::new(None));

        // Backfill search entry widgets
        {
            let mut idx = search_index.borrow_mut();
            let section = t("display-appearance");
            idx.backfill_widget("appearance", &section, None, Some(&group));
            idx.backfill_widget(
                "appearance",
                &section,
                Some(&t("display-dark-mode")),
                Some(&toggle_row),
            );
            if let Some(ref row) = nav_row {
                idx.backfill_widget(
                    "appearance",
                    &section,
                    Some(&t("display-dark-mode-settings")),
                    Some(row),
                );
            }
        }

        // Subscribe to dark-mode entities
        let reconcile = {
            let store = entity_store.clone();
            let group_ref = group.clone();
            let toggle_ref = toggle_row.clone();
            let urn_ref = current_urn.clone();
            let guard = updating.clone();

            let reconcile: Rc<dyn Fn()> = Rc::new({
                let store = store.clone();
                let group_ref = group_ref.clone();
                let toggle_ref = toggle_ref.clone();
                let urn_ref = urn_ref.clone();
                let guard = guard.clone();
                move || {
                    let entities: Vec<(Urn, DarkMode)> =
                        store.get_entities_typed(DARK_MODE_ENTITY_TYPE);

                    if let Some((urn, dm)) = entities.first() {
                        guard.set(true);
                        *urn_ref.borrow_mut() = Some(urn.clone());
                        group_ref.set_visible(true);
                        toggle_ref.set_active(dm.active);
                        guard.set(false);
                    } else {
                        *urn_ref.borrow_mut() = None;
                        group_ref.set_visible(false);
                    }
                }
            });

            entity_store.subscribe_type(DARK_MODE_ENTITY_TYPE, {
                let r = reconcile.clone();
                move || r()
            });
            let initial = reconcile.clone();
            gtk::glib::idle_add_local_once(move || initial());
            reconcile
        };

        // Roll back from cached state even when a failed action produces no diff.
        let cb = super::action_reconciliation::reconciled_actions(
            entity_store,
            action_callback,
            reconcile,
        );
        toggle_row.connect_active_notify(move |_| {
            if updating.get() {
                return;
            }
            let urn = current_urn.borrow().clone();
            if let Some(urn) = urn {
                cb(urn, "toggle".to_string(), serde_json::Value::Null);
            }
        });

        Self { root: group }
    }
}
