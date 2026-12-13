//! Work-hours header component.
//!
//! Subscribes to the activity status entity and renders today's tracked
//! work time. Hides when the activity plugin is not running (opt-in
//! feature): the card appears only while an entity exists.

use std::rc::Rc;

use gtk::prelude::*;

use waft_protocol::entity;
use waft_ui_gtk::widgets::info_card::InfoCardWidget;

use crate::i18n::t;
use waft_client::EntityStore;

/// Displays today's work total as title, "work" as description.
///
/// Automatically hides when no activity status entity exists.
pub struct WorkHoursComponent {
    container: gtk::Box,
    _widget: Rc<InfoCardWidget>,
}

impl WorkHoursComponent {
    pub fn new(store: &Rc<EntityStore>) -> Self {
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .visible(false)
            .build();

        let widget = Rc::new(InfoCardWidget::new("media-record-symbolic", "", None));
        container.append(&widget.widget());

        let store_ref = store.clone();
        let widget_ref = widget.clone();
        let container_ref = container.clone();
        store.subscribe_type(entity::activity::ACTIVITY_STATUS_ENTITY_TYPE, move || {
            let entities =
                store_ref.get_entities_typed::<entity::activity::ActivityStatus>(
                    entity::activity::ACTIVITY_STATUS_ENTITY_TYPE,
                );
            match entities.first() {
                Some((_urn, status)) => {
                    widget_ref.set_title(&format_work_seconds(status.today_work_seconds));
                    widget_ref.set_description(Some(&t("work-hours-label")));
                    container_ref.set_visible(true);
                }
                None => {
                    container_ref.set_visible(false);
                }
            }
        });

        Self {
            container,
            _widget: widget,
        }
    }

    pub fn widget(&self) -> gtk::Widget {
        self.container.clone().upcast()
    }
}

/// `1 h 25 min` / `25 min` / `0 min`.
fn format_work_seconds(seconds: u64) -> String {
    let total_minutes = seconds / 60;
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    if hours > 0 {
        format!("{hours} h {minutes} min")
    } else {
        format!("{minutes} min")
    }
}
