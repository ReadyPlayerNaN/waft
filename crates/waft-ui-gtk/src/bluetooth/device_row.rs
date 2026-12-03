//! Bluetooth device row widget for menu device lists.
//!
//! A horizontal button row showing device icon, optional battery icon,
//! device name, and a spinner/switch indicator for connection state.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;

use crate::bluetooth::device_icon::resolve_device_type_icon;
use crate::icons::{Icon, IconWidget};

/// Resolve device_type string to a themed icon name.
pub fn device_type_icon(device_type: &str) -> &'static str {
    resolve_device_type_icon(device_type)
}

/// Pick a battery icon name based on percentage.
pub fn battery_icon_name(pct: u8) -> &'static str {
    match pct {
        0..=10 => "battery-level-0-symbolic",
        11..=30 => "battery-caution-symbolic",
        31..=50 => "battery-level-30-symbolic",
        51..=70 => "battery-level-50-symbolic",
        71..=90 => "battery-level-70-symbolic",
        _ => "battery-full-symbolic",
    }
}

/// Properties for initializing a bluetooth device row.
#[derive(Clone, PartialEq)]
pub struct BluetoothDeviceRowProps {
    pub device_type: String,
    pub name: String,
    pub battery_icon: Option<String>,
    pub connected: bool,
    pub transitioning: bool,
}

/// Output events from the bluetooth device row.
pub enum BluetoothDeviceRowOutput {
    ToggleConnect,
}

/// Dumb widget: built once, updated in place, emits
/// [`BluetoothDeviceRowOutput::ToggleConnect`] on click.
pub struct BluetoothDeviceRow {
    button: gtk::Button,
    device_icon: IconWidget,
    battery_icon: IconWidget,
    name_label: gtk::Label,
    spinner: gtk::Spinner,
    display_switch: gtk::Switch,
    output: Callback<BluetoothDeviceRowOutput>,
}

impl BluetoothDeviceRow {
    fn apply_props(&self, props: &BluetoothDeviceRowProps) {
        let device_icon = resolve_device_type_icon(&props.device_type);
        self.device_icon
            .update_icon(&[Icon::Themed(device_icon.to_string())]);

        let hints: Vec<Icon> = props
            .battery_icon
            .as_ref()
            .map(|name| vec![Icon::Themed(name.clone())])
            .unwrap_or_default();
        self.battery_icon.update_icon(&hints);
        self.battery_icon
            .widget()
            .set_visible(props.battery_icon.is_some());

        self.name_label.set_text(&props.name);
        self.spinner.set_spinning(props.transitioning);
        self.spinner.set_visible(props.transitioning);
        self.display_switch.set_active(props.connected);
        self.button.set_sensitive(!props.transitioning);
    }

    pub fn build(props: &BluetoothDeviceRowProps) -> Self {
        let output: Callback<BluetoothDeviceRowOutput> = Rc::new(RefCell::new(None));

        let device_icon = resolve_device_type_icon(&props.device_type);
        let device_icon_widget =
            IconWidget::with_fallback(&[Icon::Themed(device_icon.to_string())], 16, true);

        let battery_icon = IconWidget::with_fallback(
            &props
                .battery_icon
                .as_ref()
                .map(|name| vec![Icon::Themed(name.clone())])
                .unwrap_or_default(),
            16,
            true,
        );
        battery_icon
            .widget()
            .set_visible(props.battery_icon.is_some());

        let icon_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        icon_box.set_valign(gtk::Align::Center);
        icon_box.set_hexpand(false);
        icon_box.set_vexpand(false);
        icon_box.append(device_icon_widget.widget());
        icon_box.append(battery_icon.widget());

        let name_label = gtk::Label::new(Some(&props.name));
        name_label.set_hexpand(true);
        name_label.set_xalign(0.0);
        name_label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let spinner = gtk::Spinner::new();
        spinner.set_spinning(props.transitioning);
        spinner.set_visible(props.transitioning);

        let display_switch = gtk::Switch::new();
        display_switch.set_active(props.connected);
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
        button.set_sensitive(!props.transitioning);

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
                cb(BluetoothDeviceRowOutput::ToggleConnect);
            }
        });

        let this = Self {
            button,
            device_icon: device_icon_widget,
            battery_icon,
            name_label,
            spinner,
            display_switch,
            output,
        };
        this.apply_props(props);
        this
    }

    pub fn update(&self, props: &BluetoothDeviceRowProps) {
        self.apply_props(props);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.button.clone().upcast()
    }

    pub fn connect_output<F: Fn(BluetoothDeviceRowOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
