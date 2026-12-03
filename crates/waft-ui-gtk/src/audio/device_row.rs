//! Audio device row widget for device selection menus.
//!
//! A horizontal button row showing device type icon, optional connection icon
//! (e.g. bluetooth), device name, and a checkmark when this device is the
//! active/default device.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;
use waft_protocol::entity::audio::AudioDeviceKind;

use crate::audio::icon::{audio_connection_icon, audio_device_icon};
use crate::icons::{Icon, IconWidget};

/// Properties for initializing an audio device row.
#[derive(Clone, PartialEq)]
pub struct AudioDeviceRowProps {
    pub device_type: String,
    pub connection_type: Option<String>,
    pub kind: AudioDeviceKind,
    pub name: String,
    pub active: bool,
}

/// Output events from the audio device row.
pub enum AudioDeviceRowOutput {
    SelectAsDefault,
}

/// Dumb widget: built once, updated in place, emits
/// [`AudioDeviceRowOutput::SelectAsDefault`] on click.
pub struct AudioDeviceRow {
    button: gtk::Button,
    device_icon: IconWidget,
    connection_icon: IconWidget,
    name_label: gtk::Label,
    active_icon: IconWidget,
    output: Callback<AudioDeviceRowOutput>,
}

impl AudioDeviceRow {
    fn apply_props(&self, props: &AudioDeviceRowProps) {
        let device_icon_name = audio_device_icon(&props.device_type, props.kind);
        self.device_icon
            .update_icon(&[Icon::Themed(device_icon_name.to_string())]);

        let conn_icon_name = props
            .connection_type
            .as_deref()
            .and_then(audio_connection_icon);
        let hints: Vec<Icon> = conn_icon_name
            .map(|name| vec![Icon::Themed(name.to_string())])
            .unwrap_or_default();
        self.connection_icon.update_icon(&hints);
        self.connection_icon
            .widget()
            .set_visible(conn_icon_name.is_some());

        self.name_label.set_text(&props.name);
        self.active_icon
            .update_icon(&[Icon::Themed("object-select-symbolic".to_string())]);
        self.active_icon.widget().set_visible(props.active);
    }

    pub fn build(props: &AudioDeviceRowProps) -> Self {
        let output: Callback<AudioDeviceRowOutput> = Rc::new(RefCell::new(None));

        let device_icon_name = audio_device_icon(&props.device_type, props.kind);
        let device_icon =
            IconWidget::with_fallback(&[Icon::Themed(device_icon_name.to_string())], 16, true);

        let conn_icon_name = props
            .connection_type
            .as_deref()
            .and_then(audio_connection_icon);
        let connection_icon = IconWidget::with_fallback(
            &conn_icon_name
                .map(|name| vec![Icon::Themed(name.to_string())])
                .unwrap_or_default(),
            16,
            true,
        );
        connection_icon
            .widget()
            .set_visible(conn_icon_name.is_some());

        let icon_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        icon_box.set_valign(gtk::Align::Center);
        icon_box.set_hexpand(false);
        icon_box.set_vexpand(false);
        icon_box.append(device_icon.widget());
        icon_box.append(connection_icon.widget());

        let name_label = gtk::Label::new(Some(&props.name));
        name_label.set_hexpand(true);
        name_label.set_xalign(0.0);
        name_label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let active_icon = IconWidget::with_fallback(
            &[Icon::Themed("object-select-symbolic".to_string())],
            16,
            true,
        );
        active_icon.widget().set_visible(props.active);
        let right_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        right_box.set_valign(gtk::Align::Center);
        right_box.set_hexpand(false);
        right_box.set_vexpand(false);
        right_box.append(active_icon.widget());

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
                cb(AudioDeviceRowOutput::SelectAsDefault);
            }
        });

        let this = Self {
            button,
            device_icon,
            connection_icon,
            name_label,
            active_icon,
            output,
        };
        this.apply_props(props);
        this
    }

    pub fn update(&self, props: &AudioDeviceRowProps) {
        self.apply_props(props);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.button.clone().upcast()
    }

    pub fn connect_output<F: Fn(AudioDeviceRowOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
