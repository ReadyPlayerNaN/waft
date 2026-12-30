//! WiFi settings page -- smart container.
//!
//! Subscribes to `EntityStore` for `network-adapter` (wireless) and `wifi-network`
//! entity types. On entity changes, reconciles adapter groups and network lists.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::i18n::t;
use crate::keyed_widget_list::reorder_children;
use crate::search_index::SearchIndex;
use crate::wifi::adapter_group::{WifiAdapterGroup, WifiAdapterGroupOutput, WifiAdapterGroupProps};
use crate::wifi::available_networks_group::{AvailableNetworksGroup, AvailableNetworksGroupOutput};
use crate::wifi::known_networks_group::KnownNetworksGroup;
use crate::wifi::password_dialog::show_password_dialog;
use crate::wifi::share_dialog::show_share_dialog;
use adw::prelude::*;
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::Urn;
use waft_protocol::entity::network::AIRPLANE_MODE_ENTITY_TYPE;
use waft_protocol::entity::network::{
    ADAPTER_ENTITY_TYPE, AdapterKind, AirplaneMode, NetworkAdapter,
    TETHERING_CONNECTION_ENTITY_TYPE, TetheringConnection, WiFiNetwork,
};

/// Smart container for the WiFi settings page.
pub struct WiFiPage {
    pub root: gtk::Box,
}

struct WiFiPageState {
    adapters_box: gtk::Box,
    adapters: HashMap<String, WifiAdapterGroup>,
    known_group: KnownNetworksGroup,
    available_group: AvailableNetworksGroup,
    search_index: Rc<RefCell<SearchIndex>>,
    navigation_view: adw::NavigationView,
    pending_share_ssid: Rc<RefCell<Option<String>>>,
}

#[cfg(test)]
mod spock;

fn available_networks(networks: &[(Urn, WiFiNetwork)]) -> Vec<(Urn, WiFiNetwork)> {
    // A temporary connection can be active without a saved profile.
    let mut available: Vec<_> = networks.iter().filter(|(_, n)| !n.known).cloned().collect();
    available.sort_by_key(|(_, n)| std::cmp::Reverse(n.strength));
    available
}

impl WiFiPage {
    /// Phase 1: Register static search entries without constructing widgets.
    pub fn register_search(idx: &mut SearchIndex) {
        let page_title = t("settings-wifi");
        idx.add_section_deferred(
            "wifi",
            &page_title,
            &t("wifi-known-networks"),
            "wifi-known-networks",
        );
        idx.add_section_deferred(
            "wifi",
            &page_title,
            &t("wifi-available-networks"),
            "wifi-available-networks",
        );
    }

    pub fn new(
        entity_store: &Rc<EntityStore>,
        action_callback: &EntityActionCallback,
        search_index: &Rc<RefCell<SearchIndex>>,
        navigation_view: &adw::NavigationView,
    ) -> Self {
        let root = crate::page_layout::page_root();

        // -- Airplane mode (top): one toggle over all radios --
        let airplane_group = adw::PreferencesGroup::builder()
            .title(t("wifi-airplane"))
            .build();
        let airplane_row = adw::SwitchRow::builder().title(t("wifi-airplane")).build();
        airplane_group.add(&airplane_row);
        root.append(&airplane_group);
        let airplane_updating = Rc::new(std::cell::Cell::new(false));
        let airplane_urn: Rc<RefCell<Option<Urn>>> = Rc::new(RefCell::new(None));
        {
            let updating = airplane_updating.clone();
            let urn_slot = airplane_urn.clone();
            let cb = action_callback.clone();
            airplane_row.connect_active_notify(move |row| {
                if updating.get() {
                    return;
                }
                let Some(urn) = urn_slot.borrow().clone() else {
                    return;
                };
                let action = if row.is_active() { "enable" } else { "disable" };
                cb(urn, action.to_string(), serde_json::Value::Null);
            });
        }

        let adapters_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .build();
        root.append(&adapters_box);

        let known_group = KnownNetworksGroup::new();
        root.append(&known_group.root);

        let available_group = AvailableNetworksGroup::new();
        root.append(&available_group.root);

        // -- Tethering (bottom): hotspot profiles with activate/deactivate --
        let tethering_group = adw::PreferencesGroup::builder()
            .title(t("wifi-tethering"))
            .build();
        tethering_group.set_visible(false);
        root.append(&tethering_group);
        let tethering_rows: Rc<
            RefCell<HashMap<String, crate::wired::connection_row::WiredConnectionRow>>,
        > = Rc::new(RefCell::new(HashMap::new()));

        // Backfill search entry widgets
        {
            let mut idx = search_index.borrow_mut();
            idx.backfill_widget(
                "wifi",
                &t("wifi-known-networks"),
                None,
                Some(&known_group.root),
            );
            idx.backfill_widget(
                "wifi",
                &t("wifi-available-networks"),
                None,
                Some(&available_group.root),
            );
        }

        // Wire available networks group scan button output
        {
            let store = entity_store.clone();
            let cb = action_callback.clone();
            let connect_cb = action_callback.clone();
            let root_for_dialog = root.clone();
            available_group.connect_output(move |output| match output {
                AvailableNetworksGroupOutput::Scan => {
                    let adapters: Vec<(Urn, NetworkAdapter)> =
                        store.get_entities_typed(ADAPTER_ENTITY_TYPE);
                    for (urn, adapter) in &adapters {
                        if adapter.kind == AdapterKind::Wireless && adapter.enabled {
                            cb(urn.clone(), "scan".to_string(), serde_json::Value::Null);
                        }
                    }
                }
                AvailableNetworksGroupOutput::ConnectWithPassword { urn, ssid } => {
                    let connect_cb = connect_cb.clone();
                    let urn = urn.clone();
                    show_password_dialog(&root_for_dialog, &ssid, move |password| {
                        connect_cb(
                            urn.clone(),
                            "connect".to_string(),
                            serde_json::json!({ "password": password }),
                        );
                    });
                }
            });
        }

        // Handle action errors (e.g., wrong password, enterprise not supported)
        {
            entity_store.on_action_error(move |_action_id, error| match error.as_str() {
                "password-required" => {
                    log::warn!("[wifi-page] unexpected password-required from plugin");
                }
                "enterprise-not-supported" => {
                    log::info!("[wifi-page] enterprise network not supported");
                }
                _ => {
                    log::warn!("[wifi-page] action error: {error}");
                }
            });
        }

        let pending_share_ssid: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        // Handle action success: show QR dialog when share response arrives
        {
            let pending = pending_share_ssid.clone();
            let root_for_dialog = root.clone();
            entity_store.on_action_success(move |_action_id, data| {
                let Some(ssid) = pending.borrow_mut().take() else {
                    return;
                };
                if let Some(data) = data {
                    if let Some(qr_string) = data.get("qr_string").and_then(|v| v.as_str()) {
                        show_share_dialog(&root_for_dialog, &ssid, qr_string);
                    } else {
                        log::warn!("[wifi-page] share action succeeded but no qr_string in data");
                    }
                } else {
                    log::warn!("[wifi-page] share action succeeded but no data returned");
                }
            });
        }

        let state = Rc::new(RefCell::new(WiFiPageState {
            adapters_box,
            adapters: HashMap::new(),
            known_group,
            available_group,
            search_index: search_index.clone(),
            navigation_view: navigation_view.clone(),
            pending_share_ssid: pending_share_ssid.clone(),
        }));

        // Subscribe to adapter, network, airplane and tethering changes
        crate::subscription::subscribe_dual_entities::<NetworkAdapter, WiFiNetwork, _>(
            entity_store,
            ADAPTER_ENTITY_TYPE,
            WiFiNetwork::ENTITY_TYPE,
            {
                let state = state.clone();
                let cb = action_callback.clone();
                move |adapters, networks| {
                    log::debug!(
                        "[wifi-page] Reconciling: {} adapters, {} networks",
                        adapters.len(),
                        networks.len()
                    );
                    Self::reconcile_adapters(&state, &adapters, &cb);
                    Self::reconcile_networks(&state, &networks, &adapters, &cb);
                }
            },
        );

        crate::subscription::subscribe_entities::<AirplaneMode, _>(
            entity_store,
            AIRPLANE_MODE_ENTITY_TYPE,
            {
                let urn_slot = airplane_urn.clone();
                let updating = airplane_updating.clone();
                let row = airplane_row.clone();
                move |airplanes| {
                    let Some((urn, airplane)) = airplanes.first() else {
                        return;
                    };
                    *urn_slot.borrow_mut() = Some(urn.clone());
                    updating.set(true);
                    row.set_active(airplane.enabled);
                    updating.set(false);
                    let subtitle = if airplane.any_hardware_killed {
                        t("wifi-airplane-hardware")
                    } else {
                        String::new()
                    };
                    row.set_subtitle(&subtitle);
                }
            },
        );

        crate::subscription::subscribe_entities::<TetheringConnection, _>(
            entity_store,
            TETHERING_CONNECTION_ENTITY_TYPE,
            {
                let group = tethering_group.clone();
                let rows = tethering_rows.clone();
                let cb = action_callback.clone();
                move |tetherings| {
                    Self::reconcile_tethering(&group, &rows, &tetherings, &cb);
                }
            },
        );

        Self { root }
    }

    /// Reconcile adapter groups with current adapter data.
    fn reconcile_adapters(
        state: &Rc<RefCell<WiFiPageState>>,
        adapters: &[(Urn, NetworkAdapter)],
        action_callback: &EntityActionCallback,
    ) {
        let mut st = state.borrow_mut();
        let wireless: Vec<_> = adapters
            .iter()
            .filter(|(_, adapter)| adapter.kind == AdapterKind::Wireless)
            .collect();
        let ordered_keys: Vec<String> = wireless
            .iter()
            .map(|(urn, _)| urn.as_str().to_string())
            .collect();
        let seen: std::collections::HashSet<String> = ordered_keys.iter().cloned().collect();

        for (urn, adapter) in wireless {
            let key = urn.as_str().to_string();
            let props = WifiAdapterGroupProps {
                name: adapter.name.clone(),
                enabled: adapter.enabled,
            };
            if let Some(existing) = st.adapters.get(&key) {
                existing.update(&props);
            } else {
                let group = WifiAdapterGroup::build(&props);
                let row_urn = urn.clone();
                let cb = action_callback.clone();
                group.connect_output(move |output| {
                    let action = match output {
                        WifiAdapterGroupOutput::Enable => "activate",
                        WifiAdapterGroupOutput::Disable => "deactivate",
                    };
                    cb(row_urn.clone(), action.to_string(), serde_json::Value::Null);
                });
                st.adapters_box.append(&group.widget());
                st.adapters.insert(key, group);
            }
        }

        let stale: Vec<String> = st
            .adapters
            .keys()
            .filter(|key| !seen.contains(*key))
            .cloned()
            .collect();
        for key in stale {
            if let Some(group) = st.adapters.remove(&key) {
                st.adapters_box.remove(&group.widget());
            }
        }

        reorder_children(
            &st.adapters_box,
            ordered_keys
                .into_iter()
                .filter_map(|key| st.adapters.get(&key).map(WifiAdapterGroup::widget)),
        );
    }

    fn reconcile_networks(
        state: &Rc<RefCell<WiFiPageState>>,
        networks: &[(Urn, WiFiNetwork)],
        adapters: &[(Urn, NetworkAdapter)],
        action_callback: &EntityActionCallback,
    ) {
        let nav_view = state.borrow().navigation_view.clone();
        let mut state = state.borrow_mut();

        let known: Vec<(Urn, WiFiNetwork)> =
            networks.iter().filter(|(_, n)| n.known).cloned().collect();

        let available = available_networks(networks);

        let any_scanning = adapters
            .iter()
            .any(|(_, a)| a.kind == AdapterKind::Wireless && a.scanning);

        let pending_share = state.pending_share_ssid.clone();
        state
            .known_group
            .reconcile(&known, action_callback, &nav_view, &pending_share);
        state
            .available_group
            .reconcile(&available, any_scanning, action_callback);

        // Update dynamic search entries for networks
        {
            let mut idx = state.search_index.borrow_mut();
            let page_title = t("settings-wifi");

            // Known networks
            let known_section = t("wifi-known-networks");
            idx.remove_entries("wifi", &known_section);
            idx.add_section(
                "wifi",
                &page_title,
                &known_section,
                "wifi-known-networks",
                &state.known_group.root,
            );
            for (_, network) in known.iter() {
                idx.add_input(
                    "wifi",
                    &page_title,
                    &known_section,
                    &network.ssid,
                    &network.ssid,
                    &state.known_group.root,
                );
            }

            // Available networks
            let available_section = t("wifi-available-networks");
            idx.remove_entries("wifi", &available_section);
            idx.add_section(
                "wifi",
                &page_title,
                &available_section,
                "wifi-available-networks",
                &state.available_group.root,
            );
            for (_, network) in available.iter() {
                idx.add_input(
                    "wifi",
                    &page_title,
                    &available_section,
                    &network.ssid,
                    &network.ssid,
                    &state.available_group.root,
                );
            }
        }
    }

    /// Reconcile tethering profile rows with current tethering connections.
    fn reconcile_tethering(
        group: &adw::PreferencesGroup,
        rows: &Rc<RefCell<HashMap<String, crate::wired::connection_row::WiredConnectionRow>>>,
        tetherings: &[(Urn, TetheringConnection)],
        action_callback: &EntityActionCallback,
    ) {
        let mut rows = rows.borrow_mut();

        group.set_visible(!tetherings.is_empty());

        // Remove rows for profiles no longer present.
        let seen: std::collections::HashSet<String> = tetherings
            .iter()
            .map(|(urn, _)| urn.as_str().to_string())
            .collect();
        let to_remove: Vec<String> = rows
            .keys()
            .filter(|k| !seen.contains(*k))
            .cloned()
            .collect();
        for key in to_remove {
            if let Some(row) = rows.remove(&key) {
                group.remove(&row.widget());
            }
        }

        for (urn, tethering) in tetherings {
            let urn_str = urn.as_str().to_string();
            if let Some(row) = rows.get_mut(&urn_str) {
                row.update(&crate::wired::connection_row::ConnectionRowProps {
                    name: tethering.name.clone(),
                    active: tethering.active,
                });
            } else {
                let row = crate::wired::connection_row::WiredConnectionRow::build(
                    &crate::wired::connection_row::ConnectionRowProps {
                        name: tethering.name.clone(),
                        active: tethering.active,
                    },
                );
                let row_urn = urn.clone();
                let cb = action_callback.clone();
                row.connect_output(move |output| {
                    let action = match output {
                        crate::wired::connection_row::ConnectionRowOutput::Activate => "activate",
                        crate::wired::connection_row::ConnectionRowOutput::Deactivate => {
                            "deactivate"
                        }
                    };
                    cb(row_urn.clone(), action.to_string(), serde_json::Value::Null);
                });
                group.add(&row.widget());
                rows.insert(urn_str, row);
            }
        }
    }
}
