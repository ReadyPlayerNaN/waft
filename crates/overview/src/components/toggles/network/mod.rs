//! Network adapter and VPN toggle components.
//!
//! Each network type has its own toggle struct:
//! - `WifiToggles` -- wireless adapters + wifi-network menus
//! - `WiredToggles` -- wired adapters + ethernet-connection profiles + IP info
//! - `VpnToggles` -- consolidated VPN toggle with per-connection rows
//! - `TetheringToggles` -- tethering adapters + tethering-connection rows

mod airplane;
mod network_menu_logic;
mod tethering;
mod vpn;
mod wifi;
mod wired;

pub use airplane::airplane_toggle;
pub use tethering::TetheringToggles;
pub use vpn::VpnToggles;
pub use wifi::WifiToggles;
pub use wired::WiredToggles;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use waft_protocol::entity;
use waft_ui_gtk::widgets::feature_toggle::FeatureToggleWidget;

use crate::ui::feature_toggles::menu::FeatureToggleMenuWidget;
use crate::ui::feature_toggles::menu_info_row::FeatureToggleMenuInfoRow;
use crate::ui::feature_toggles::menu_settings::FeatureToggleMenuSettingsButton;
use waft_ui_gtk::widgets::connection_row::ConnectionRow;
use waft_ui_gtk::widgets::wifi_network_row::WifiNetworkRow;

/// A tracked toggle entry for a network adapter or VPN.
pub(super) struct ToggleEntry {
    urn_str: String,
    toggle: Rc<FeatureToggleWidget>,
    menu: FeatureToggleMenuWidget,
    network_rows: RefCell<Vec<NetworkRow>>,
    info_rows: RefCell<Vec<FeatureToggleMenuInfoRow>>,
    weight: i32,
    /// Tracks connected state for click handler closures that need fresh state.
    connected: Rc<Cell<bool>>,
    /// Settings button for adapter menus (None for VPN/Tethering).
    settings_button: Option<FeatureToggleMenuSettingsButton>,
    /// Label for the settings button (needed for update() calls).
    settings_button_label: Option<String>,
    /// Separator above the settings button (VPN only, keeps it as the last
    /// item under a line).
    settings_separator: Option<gtk::Separator>,
}

impl ToggleEntry {
    /// Reorder the separator and the settings button to the end of the menu
    /// so the button stays the last item under a line after row updates.
    pub(super) fn move_settings_to_bottom(&self) {
        if let Some(ref separator) = self.settings_separator {
            self.menu
                .reorder_child_after(separator, self.menu.last_child().as_ref());
        }
        if let Some(ref button) = self.settings_button {
            self.menu
                .reorder_child_after(&button.widget(), self.menu.last_child().as_ref());
        }
    }
}

/// A single network row in the menu.
pub(super) enum NetworkRow {
    /// WiFi rows using the reusable WiFi network widget.
    WifiNetwork {
        urn_str: String,
        row: Rc<WifiNetworkRow>,
        connected: Rc<Cell<bool>>,
    },
    /// Ethernet rows using a plain gtk::Box layout.
    Plain { urn_str: String, root: gtk::Box },
    /// VPN/Tethering rows using the extracted ConnectionRow widget.
    Connection {
        urn_str: String,
        row: Rc<ConnectionRow>,
    },
}

impl NetworkRow {
    fn urn_str(&self) -> &str {
        match self {
            NetworkRow::WifiNetwork { urn_str, .. } => urn_str,
            NetworkRow::Plain { urn_str, .. } => urn_str,
            NetworkRow::Connection { urn_str, .. } => urn_str,
        }
    }

    fn remove_from(&self, parent: &gtk::Box) {
        match self {
            NetworkRow::WifiNetwork { row, .. } => parent.remove(&row.widget()),
            NetworkRow::Plain { root, .. } => parent.remove(root),
            NetworkRow::Connection { row, .. } => parent.remove(&row.widget()),
        }
    }
}

/// Determine the icon for a network adapter based on its kind and state.
fn adapter_icon(adapter: &entity::network::NetworkAdapter) -> String {
    match &adapter.kind {
        entity::network::AdapterKind::Wired => {
            if adapter.connected {
                "network-wired-symbolic"
            } else {
                "network-wired-disconnected-symbolic"
            }
        }
        entity::network::AdapterKind::Wireless => {
            if adapter.connected {
                "network-wireless-signal-good-symbolic" // Will be updated by child network data
            } else {
                "network-wireless-offline-symbolic"
            }
        }
        entity::network::AdapterKind::Tethering => "network-cellular-symbolic",
    }
    .to_string()
}

/// Determine the title for a network adapter based on its kind.
fn adapter_title(adapter: &entity::network::NetworkAdapter) -> String {
    match &adapter.kind {
        entity::network::AdapterKind::Wired => crate::i18n::t("network-wired"),
        entity::network::AdapterKind::Wireless => "Wi-Fi".to_string(),
        entity::network::AdapterKind::Tethering => "Tethering".to_string(),
    }
}
