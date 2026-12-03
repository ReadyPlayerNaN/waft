//! Backup method row widget for menu method lists.
//!
//! A horizontal button row showing a method icon, method name, and
//! a switch indicator for enabled state.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;

use crate::icons::{Icon, IconWidget};

/// Properties for initializing a backup method row.
#[derive(Clone, PartialEq)]
pub struct BackupMethodRowProps {
    pub icon: String,
    pub name: String,
    pub enabled: bool,
}

/// Output events from the backup method row.
pub enum BackupMethodRowOutput {
    ToggleMethod,
}

/// Dumb widget: built once, updated in place, emits
/// [`BackupMethodRowOutput::ToggleMethod`] on click.
pub struct BackupMethodRow {
    button: gtk::Button,
    icon: IconWidget,
    name_label: gtk::Label,
    display_switch: gtk::Switch,
    output: Callback<BackupMethodRowOutput>,
}

impl BackupMethodRow {
    fn apply_props(&self, props: &BackupMethodRowProps) {
        self.icon.update_icon(&[Icon::Themed(props.icon.clone())]);
        self.name_label.set_text(&props.name);
        self.display_switch.set_active(props.enabled);
    }

    pub fn build(props: &BackupMethodRowProps) -> Self {
        let output: Callback<BackupMethodRowOutput> = Rc::new(RefCell::new(None));

        let icon = IconWidget::with_fallback(&[Icon::Themed(props.icon.clone())], 16, true);

        let name_label = gtk::Label::new(Some(&props.name));
        name_label.set_hexpand(true);
        name_label.set_xalign(0.0);
        name_label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let display_switch = gtk::Switch::new();
        display_switch.set_active(props.enabled);
        display_switch.set_sensitive(false);
        display_switch.set_css_classes(&["device-switch"]);

        let button = gtk::Button::new();
        button.set_css_classes(&["flat", "device-row"]);
        button.set_hexpand(false);
        button.set_vexpand(false);

        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inner.set_hexpand(false);
        inner.set_vexpand(false);
        inner.append(icon.widget());
        inner.append(&name_label);
        inner.append(&display_switch);
        button.set_child(Some(&inner));

        let output_for_click = Rc::clone(&output);
        button.connect_clicked(move |_| {
            if let Some(ref cb) = *output_for_click.borrow() {
                cb(BackupMethodRowOutput::ToggleMethod);
            }
        });

        let this = Self {
            button,
            icon,
            name_label,
            display_switch,
            output,
        };
        this.apply_props(props);
        this
    }

    pub fn update(&self, props: &BackupMethodRowProps) {
        self.apply_props(props);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.button.clone().upcast()
    }

    pub fn connect_output<F: Fn(BackupMethodRowOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
