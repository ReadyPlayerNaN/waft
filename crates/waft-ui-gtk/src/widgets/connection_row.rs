//! Connection row widget for toggleable connection lists.
//!
//! A horizontal button row showing a connection name and a spinner/switch
//! indicator for connection state. Reusable for VPN, ethernet profiles, etc.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;

use crate::icons::{Icon, IconWidget};

/// Properties for initializing a connection row.
#[derive(Clone, PartialEq)]
pub struct ConnectionRowProps {
    pub name: String,
    pub active: bool,
    pub transitioning: bool,
    /// Optional leading icon name (e.g. "network-vpn-symbolic").
    pub icon: Option<String>,
}

/// Output events from the connection row.
pub enum ConnectionRowOutput {
    Toggle,
}

/// Dumb widget: built once, updated in place, emits [`ConnectionRowOutput::Toggle`].
pub struct ConnectionRow {
    button: gtk::Button,
    icon: IconWidget,
    name_label: gtk::Label,
    spinner: gtk::Spinner,
    display_switch: gtk::Switch,
    output: Callback<ConnectionRowOutput>,
}

impl ConnectionRow {
    fn apply_props(&self, props: &ConnectionRowProps) {
        let hints: Vec<Icon> = props
            .icon
            .as_ref()
            .map(|name| vec![Icon::Themed(name.clone())])
            .unwrap_or_default();
        self.icon.update_icon(&hints);
        self.icon.widget().set_visible(props.icon.is_some());
        self.name_label.set_text(&props.name);
        self.spinner.set_spinning(props.transitioning);
        self.spinner.set_visible(props.transitioning);
        self.display_switch.set_active(props.active);
        self.button.set_sensitive(!props.transitioning);
    }

    pub fn build(props: &ConnectionRowProps) -> Self {
        let output: Callback<ConnectionRowOutput> = Rc::new(RefCell::new(None));

        let icon = IconWidget::with_fallback(
            &props
                .icon
                .as_ref()
                .map(|name| vec![Icon::Themed(name.clone())])
                .unwrap_or_default(),
            16,
            true,
        );
        icon.widget().set_visible(props.icon.is_some());
        let icon_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        icon_box.set_valign(gtk::Align::Center);
        icon_box.set_hexpand(false);
        icon_box.set_vexpand(false);
        icon_box.append(icon.widget());

        let name_label = gtk::Label::new(Some(&props.name));
        name_label.set_hexpand(true);
        name_label.set_xalign(0.0);
        name_label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let spinner = gtk::Spinner::new();
        spinner.set_spinning(props.transitioning);
        spinner.set_visible(props.transitioning);

        let display_switch = gtk::Switch::new();
        display_switch.set_active(props.active);
        display_switch.set_sensitive(false);
        display_switch.set_css_classes(&["device-switch"]);

        let right_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        right_box.set_valign(gtk::Align::Center);
        right_box.set_hexpand(false);
        right_box.set_vexpand(false);
        right_box.append(&spinner);
        right_box.append(&display_switch);

        let button = gtk::Button::new();
        button.set_css_classes(&["flat", "device-row"]);
        button.set_hexpand(false);
        button.set_vexpand(false);

        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inner.set_hexpand(false);
        inner.set_vexpand(false);
        inner.append(&icon_box);
        inner.append(&name_label);
        inner.append(&right_box);
        button.set_child(Some(&inner));

        let output_for_click = Rc::clone(&output);
        button.connect_clicked(move |_| {
            if let Some(ref cb) = *output_for_click.borrow() {
                cb(ConnectionRowOutput::Toggle);
            }
        });

        let this = Self {
            button,
            icon,
            name_label,
            spinner,
            display_switch,
            output,
        };
        this.apply_props(props);
        this
    }

    pub fn update(&self, props: &ConnectionRowProps) {
        self.apply_props(props);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.button.clone().upcast()
    }

    pub fn connect_output<F: Fn(ConnectionRowOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
