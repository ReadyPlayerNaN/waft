//! Attendee list widget -- section icon + vertical list of attendee rows.

use gtk::prelude::*;

use waft_protocol::entity::calendar::AttendeeStatus;

use waft_ui_gtk::icons::{Icon, IconWidget};

use super::attendee_row::{AttendeeRowComponent, AttendeeRowProps};

/// Properties for an attendee list section.
#[derive(Clone, PartialEq)]
pub struct AttendeeListProps {
    pub attendees: Vec<(String, Option<String>, AttendeeStatus)>,
}

/// Static dumb widget: built once from props, no updates, no output events.
pub struct AttendeeListComponent {
    root: gtk::Box,
}

impl AttendeeListComponent {
    pub fn build(props: &AttendeeListProps) -> Self {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        list.set_hexpand(false);
        list.set_vexpand(false);

        for (email, name, status) in &props.attendees {
            list.append(
                &AttendeeRowComponent::build(&AttendeeRowProps {
                    name: name.clone(),
                    email: email.clone(),
                    status: *status,
                })
                .widget(),
            );
        }

        let section_icon =
            IconWidget::with_fallback(&[Icon::parse("system-users-symbolic")], 16, true);
        section_icon.widget().set_hexpand(false);

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.set_hexpand(false);
        root.set_vexpand(false);
        root.append(section_icon.widget());
        root.append(&list);

        Self { root }
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
}
