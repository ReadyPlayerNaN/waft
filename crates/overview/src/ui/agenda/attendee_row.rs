//! Single attendee row widget with status icon and name.

use gtk::prelude::*;

use waft_protocol::entity::calendar::AttendeeStatus;

use waft_ui_gtk::icons::{Icon, IconWidget};

/// Map an attendee's participation status to an icon name.
pub fn attendee_status_icon_name(status: &AttendeeStatus) -> &'static str {
    match status {
        AttendeeStatus::Accepted => "object-select-symbolic",
        AttendeeStatus::Declined => "window-close-symbolic",
        AttendeeStatus::Tentative => "dialog-question-symbolic",
        AttendeeStatus::NeedsAction => "mail-unread-symbolic",
    }
}

/// Properties for a single attendee row.
#[derive(Clone, PartialEq)]
pub struct AttendeeRowProps {
    pub name: Option<String>,
    pub email: String,
    pub status: AttendeeStatus,
}

/// Static dumb widget: built once from props, no updates, no output events.
/// (Consumers rebuild rows when the attendee list changes.)
pub struct AttendeeRowComponent {
    row: gtk::Box,
}

impl AttendeeRowComponent {
    pub fn build(props: &AttendeeRowProps) -> Self {
        let icon_name = attendee_status_icon_name(&props.status);
        let display_name = props.name.as_deref().unwrap_or(&props.email);

        let icon = IconWidget::with_fallback(&[Icon::parse(icon_name)], 12, true);
        icon.widget().set_hexpand(false);

        let label = gtk::Label::new(Some(display_name));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.add_css_class("dim-label");
        label.set_hexpand(false);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.set_hexpand(false);
        row.set_vexpand(false);
        row.append(icon.widget());
        row.append(&label);

        Self { row }
    }

    pub fn widget(&self) -> gtk::Widget {
        self.row.clone().upcast()
    }
}
