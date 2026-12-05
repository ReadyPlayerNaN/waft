//! Airplane mode toggle component.
//!
//! Subscribes to the `airplane-mode` entity type (aggregate of Wi-Fi, WWAN,
//! and Bluetooth radios provided by the networkmanager plugin) and renders a
//! FeatureToggleWidget that enables/disables all radios. Hidden until entity
//! data arrives from the daemon.

use std::rc::Rc;

use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::{Urn, entity};

use crate::ui::feature_toggles::simple_toggle::{SimpleToggle, SimpleToggleConfig, ToggleUpdate};

pub fn airplane_toggle(
    store: &Rc<EntityStore>,
    action_callback: &EntityActionCallback,
    rebuild_callback: Rc<dyn Fn()>,
) -> SimpleToggle {
    SimpleToggle::new(
        store,
        action_callback,
        rebuild_callback,
        SimpleToggleConfig {
            entity_type: entity::network::AIRPLANE_MODE_ENTITY_TYPE,
            urn: Urn::new(
                "networkmanager",
                entity::network::AIRPLANE_MODE_ENTITY_TYPE,
                "host",
            ),
            icon: "airplane-mode-symbolic",
            title: crate::i18n::t("airplane-title"),
            widget_id: "airplane-toggle",
            weight: 140,
            on_update: |a: &entity::network::AirplaneMode| ToggleUpdate {
                active: a.enabled,
                details: None,
                icon: None,
            },
            action_for_click: |a, _active| {
                if a.enabled {
                    "disable"
                } else {
                    "enable"
                }
            },
        },
    )
}
