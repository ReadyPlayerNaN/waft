//! Expanded details content for an agenda event card.

use gtk::prelude::*;

use waft_protocol::entity::calendar::AttendeeStatus;

use waft_ui_gtk::icons::{Icon, IconWidget};

use super::attendee_list::{AttendeeListComponent, AttendeeListProps};
use super::format::strip_html_tags;

/// Properties for agenda event details.
#[derive(Clone, PartialEq)]
pub struct AgendaDetailsProps {
    pub location: Option<String>,
    pub attendees: Vec<(String, Option<String>, AttendeeStatus)>,
    pub description: Option<String>,
}

fn section_row(icon_name: &str, text: &str) -> gtk::Box {
    let icon = IconWidget::with_fallback(&[Icon::parse(icon_name)], 16, true);
    icon.widget().set_hexpand(false);

    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.add_css_class("dim-label");
    label.set_hexpand(false);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_hexpand(false);
    row.set_vexpand(false);
    row.append(icon.widget());
    row.append(&label);
    row
}

/// Static dumb widget: built once from props, no updates, no output events.
pub struct AgendaDetailsComponent {
    root: gtk::Box,
}

impl AgendaDetailsComponent {
    pub fn build(props: &AgendaDetailsProps) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
        root.add_css_class("agenda-event-details");
        root.set_hexpand(false);
        root.set_vexpand(false);

        // Location row
        if let Some(ref location) = props.location {
            root.append(&section_row("mark-location-symbolic", location));
        }

        // Attendees section
        if !props.attendees.is_empty() {
            root.append(
                &AttendeeListComponent::build(&AttendeeListProps {
                    attendees: props.attendees.clone(),
                })
                .widget(),
            );
        }

        // Description - strip HTML if present
        if let Some(ref desc) = props.description
            && !desc.trim().is_empty()
        {
            let display_text = if desc.contains('<') && desc.contains('>') {
                strip_html_tags(desc)
            } else {
                desc.clone()
            };

            let truncated = if display_text.len() > 300 {
                let end = display_text
                    .char_indices()
                    .map(|(i, _)| i)
                    .find(|&i| i >= 300)
                    .unwrap_or(display_text.len());
                format!("{}…", &display_text[..end])
            } else {
                display_text
            };

            root.append(&section_row("text-x-generic-symbolic", &truncated));
        }

        Self { root }
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
}
