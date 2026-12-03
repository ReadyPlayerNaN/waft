//! WiFi network row widget for network selection menus.
//!
//! A clickable row showing signal strength, SSID, security, and connected state.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;

use crate::icons::IconWidget;

/// Properties for a WiFi network row.
#[derive(Clone, PartialEq)]
pub struct WifiNetworkRowProps {
    pub ssid: String,
    pub strength: u8,
    pub secure: bool,
    pub connected: bool,
}

/// Output events from a WiFi network row.
pub enum WifiNetworkRowOutput {
    Toggle,
}

/// Dumb widget: displays WiFi network properties and emits toggle clicks.
pub struct WifiNetworkRow {
    button: gtk::Button,
    signal_icon: IconWidget,
    ssid_label: gtk::Label,
    lock_icon: IconWidget,
    check_icon: IconWidget,
    output: Callback<WifiNetworkRowOutput>,
}

impl WifiNetworkRow {
    pub fn build(props: &WifiNetworkRowProps) -> Self {
        let output: Callback<WifiNetworkRowOutput> = Rc::new(RefCell::new(None));

        let signal_icon = IconWidget::from_name(signal_strength_icon(props.strength), 16);
        let ssid_label = gtk::Label::new(Some(&props.ssid));
        ssid_label.set_hexpand(true);
        ssid_label.set_xalign(0.0);
        ssid_label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let lock_icon = IconWidget::from_name("channel-secure-symbolic", 16);
        lock_icon.widget().set_visible(props.secure);
        let check_icon = IconWidget::from_name("object-select-symbolic", 16);
        check_icon.widget().set_visible(props.connected);

        let right_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        right_box.set_valign(gtk::Align::Center);
        right_box.append(lock_icon.widget());
        right_box.append(check_icon.widget());

        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inner.append(signal_icon.widget());
        inner.append(&ssid_label);
        inner.append(&right_box);

        let button = gtk::Button::new();
        button.set_css_classes(&["flat", "device-row"]);
        button.set_child(Some(&inner));

        let output_for_click = output.clone();
        button.connect_clicked(move |_| {
            if let Some(ref callback) = *output_for_click.borrow() {
                callback(WifiNetworkRowOutput::Toggle);
            }
        });

        Self {
            button,
            signal_icon,
            ssid_label,
            lock_icon,
            check_icon,
            output,
        }
    }

    pub fn update(&self, props: &WifiNetworkRowProps) {
        self.signal_icon
            .set_icon(signal_strength_icon(props.strength));
        self.ssid_label.set_text(&props.ssid);
        self.lock_icon.widget().set_visible(props.secure);
        self.check_icon.widget().set_visible(props.connected);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.button.clone().upcast()
    }

    pub fn connect_output<F: Fn(WifiNetworkRowOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}

fn signal_strength_icon(strength: u8) -> &'static str {
    match strength {
        s if s > 75 => "network-wireless-signal-excellent-symbolic",
        s if s > 50 => "network-wireless-signal-good-symbolic",
        s if s > 25 => "network-wireless-signal-ok-symbolic",
        _ => "network-wireless-signal-weak-symbolic",
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    #[ignore = "Requires a GTK display; run in isolation"]
    fn gtk_updates_existing_row_and_emits_toggle() {
        gtk::init().expect("GTK display required");
        let mut props = WifiNetworkRowProps {
            ssid: "Office".into(),
            strength: 25,
            secure: false,
            connected: false,
        };
        let row = WifiNetworkRow::build(&props);
        let widget = row.widget();
        assert!(!row.lock_icon.widget().is_visible());
        assert!(!row.check_icon.widget().is_visible());

        let clicks = Rc::new(Cell::new(0));
        let clicks_for_callback = clicks.clone();
        row.connect_output(move |WifiNetworkRowOutput::Toggle| {
            clicks_for_callback.set(clicks_for_callback.get() + 1);
        });

        props.ssid = "Office 5 GHz".into();
        props.secure = true;
        props.connected = true;
        row.update(&props);
        assert_eq!(row.widget(), widget);
        assert_eq!(row.ssid_label.text(), "Office 5 GHz");
        assert!(row.lock_icon.widget().is_visible());
        assert!(row.check_icon.widget().is_visible());
        row.button.emit_clicked();
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn signal_strength_icon_uses_expected_thresholds() {
        assert_eq!(
            signal_strength_icon(76),
            "network-wireless-signal-excellent-symbolic"
        );
        assert_eq!(
            signal_strength_icon(51),
            "network-wireless-signal-good-symbolic"
        );
        assert_eq!(
            signal_strength_icon(26),
            "network-wireless-signal-ok-symbolic"
        );
        assert_eq!(
            signal_strength_icon(25),
            "network-wireless-signal-weak-symbolic"
        );
    }
}
