//! Display power (DPMS) toggle component.
//!
//! Subscribes to the `display-power` entity type (provided by the niri
//! plugin) and renders a FeatureToggleWidget that powers all monitors
//! off/on via DPMS. Hidden until entity data arrives from the daemon.

use std::rc::Rc;

use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::{Urn, entity};

use crate::ui::feature_toggles::simple_toggle::{SimpleToggle, SimpleToggleConfig, ToggleUpdate};

pub fn display_power_toggle(
    store: &Rc<EntityStore>,
    action_callback: &EntityActionCallback,
    rebuild_callback: Rc<dyn Fn()>,
) -> SimpleToggle {
    SimpleToggle::new(
        store,
        action_callback,
        rebuild_callback,
        SimpleToggleConfig {
            entity_type: entity::display::DISPLAY_POWER_ENTITY_TYPE,
            urn: Urn::new("niri", entity::display::DISPLAY_POWER_ENTITY_TYPE, "host"),
            icon: "video-display-symbolic",
            title: crate::i18n::t("display-power-title"),
            widget_id: "display-power-toggle",
            weight: 205,
            on_update: |d: &entity::display::DisplayPower| ToggleUpdate {
                active: d.powered,
                details: None,
                icon: None,
            },
            action_for_click: |d, _active| {
                if d.powered {
                    "power-off"
                } else {
                    "power-on"
                }
            },
        },
    )
}
