//! Current project header component.
//!
//! Subscribes to the `activity-status` entity type and shows which
//! project container the focused window belongs to. Hidden while the
//! focused window is unassigned, so the header only changes for users
//! of the project feature (opt-in display).

use std::rc::Rc;

use gtk::prelude::*;

use waft_protocol::entity;
use waft_ui_gtk::widgets::info_card::InfoCardWidget;

use waft_client::EntityStore;

/// Displays the focused window's project container.
pub struct CurrentProjectComponent {
    container: gtk::Box,
    _widget: Rc<InfoCardWidget>,
}

impl CurrentProjectComponent {
    pub fn new(store: &Rc<EntityStore>) -> Self {
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .visible(false)
            .build();

        let widget = Rc::new(InfoCardWidget::new("folder-open-symbolic", "", None));
        container.append(&widget.widget());

        let store_ref = store.clone();
        let widget_ref = widget.clone();
        let container_ref = container.clone();
        store.subscribe_type(entity::activity::ACTIVITY_STATUS_ENTITY_TYPE, move || {
            let entities = store_ref
                .get_entities_typed::<entity::activity::ActivityStatus>(
                    entity::activity::ACTIVITY_STATUS_ENTITY_TYPE,
                );
            match entities.first().and_then(|(_urn, status)| status.current_project.clone()) {
                Some(project) => {
                    widget_ref.set_title(&project);
                    widget_ref.set_description(None);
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
