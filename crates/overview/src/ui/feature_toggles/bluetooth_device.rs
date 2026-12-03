use std::cell::RefCell;
use std::rc::Rc;
use waft_core::Callback;
use waft_ui_gtk::bluetooth::resolve_device_type_icon;
use waft_ui_gtk::icons::Icon;

use super::menu_button::{FeatureToggleMenuButton, FeatureToggleMenuButtonProps};

/// Properties for a single Bluetooth device row.
#[derive(Clone, PartialEq)]
pub struct BluetoothDeviceRowProps {
    pub device_type: String,
    pub name: String,
    pub connected: bool,
    pub power: Option<u8>,
    pub transitioning: bool,
}

/// Output events from the Bluetooth device row.
pub enum BluetoothDeviceRowOutput {
    ToggleConnect,
}

fn menu_button_props(props: &BluetoothDeviceRowProps) -> FeatureToggleMenuButtonProps {
    let device_icon = resolve_device_type_icon(&props.device_type);
    let secondary_icon = props
        .power
        .map(|pwr| vec![Icon::parse(resolve_battery_icon_name(pwr))])
        .unwrap_or_default();
    FeatureToggleMenuButtonProps {
        disabled: false,
        name: props.name.clone(),
        working: props.transitioning,
        primary_icon: vec![Icon::parse(device_icon)],
        secondary_icon,
        visible: true,
        switch_active: Some(props.connected || props.transitioning),
    }
}

/// Bluetooth device row for the feature toggle menu. Dumb widget wrapping
/// [`FeatureToggleMenuButton`], forwarding clicks as [`BluetoothDeviceRowOutput`].
pub struct BluetoothDeviceRow {
    button: FeatureToggleMenuButton,
    output: Callback<BluetoothDeviceRowOutput>,
}

impl BluetoothDeviceRow {
    pub fn build(props: &BluetoothDeviceRowProps) -> Self {
        let button = FeatureToggleMenuButton::build(&menu_button_props(props));
        let output: Callback<BluetoothDeviceRowOutput> = Rc::new(RefCell::new(None));
        button.connect_output({
            let output = Rc::clone(&output);
            move |_click| {
                if let Some(ref cb) = *output.borrow() {
                    cb(BluetoothDeviceRowOutput::ToggleConnect);
                }
            }
        });
        Self { button, output }
    }

    pub fn update(&self, props: &BluetoothDeviceRowProps) {
        self.button.update(&menu_button_props(props));
    }

    pub fn widget(&self) -> gtk::Widget {
        self.button.widget()
    }

    pub fn connect_output<F: Fn(BluetoothDeviceRowOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}

fn resolve_battery_icon_name(pct: u8) -> &'static str {
    match pct {
        0..=10 => "battery-level-0-symbolic",
        11..=30 => "battery-caution-symbolic",
        31..=50 => "battery-level-30-symbolic",
        51..=70 => "battery-level-50-symbolic",
        71..=90 => "battery-level-70-symbolic",
        _ => "battery-full-symbolic",
    }
}
