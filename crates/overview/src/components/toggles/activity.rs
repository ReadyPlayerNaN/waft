//! Activity tracking toggle component.
//!
//! Subscribes to the `activity-status` entity type and renders a
//! FeatureToggleWidget that flips the opt-in activity recorder.
//! Details show the current focus state while recording; the tile is
//! hidden until entity data arrives from the daemon.

use std::rc::Rc;

use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::{Urn, entity};

use crate::ui::feature_toggles::simple_toggle::{SimpleToggle, SimpleToggleConfig, ToggleUpdate};

pub fn activity_toggle(
    store: &Rc<EntityStore>,
    action_callback: &EntityActionCallback,
    rebuild_callback: Rc<dyn Fn()>,
) -> SimpleToggle {
    SimpleToggle::new(
        store,
        action_callback,
        rebuild_callback,
        SimpleToggleConfig {
            entity_type: entity::activity::ACTIVITY_STATUS_ENTITY_TYPE,
            urn: Urn::new("activity", "activity-status", "default"),
            icon: "media-record-symbolic",
            title: crate::i18n::t("activity-title"),
            widget_id: "activity-toggle",
            weight: 310,
            on_update: |s: &entity::activity::ActivityStatus| ToggleUpdate {
                active: s.enabled,
                details: if !s.enabled {
                    None
                } else if s.locked {
                    Some(crate::i18n::t("activity-toggle-locked"))
                } else if s.idle {
                    Some(crate::i18n::t("activity-toggle-idle"))
                } else {
                    s.current_app_id.clone().or_else(|| Some(crate::i18n::t("activity-toggle-active")))
                },
                icon: None,
            },
            action_for_click: |_s, _active| "toggle",
        },
    )
}
