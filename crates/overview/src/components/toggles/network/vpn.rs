//! VPN toggle.
//!
//! Subscribes to the `vpn` entity type. Presents a single consolidated VPN toggle
//! with expandable menu showing individual VPN connections.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::Urn;
use waft_protocol::entity;
use waft_ui_gtk::menu_state::{menu_id_for_widget, toggle_menu};
use waft_ui_gtk::widgets::connection_row::{
    ConnectionRow, ConnectionRowOutput, ConnectionRowProps,
};
use waft_ui_gtk::widgets::feature_toggle::{
    FeatureToggleOutput, FeatureToggleProps, FeatureToggleWidget,
};

use super::{NetworkRow, ToggleEntry};
use crate::components::toggles::settings_app_tracker::SettingsAppTracker;
use crate::layout::types::WidgetFeatureToggle;
use crate::ui::feature_toggles::menu::FeatureToggleMenuWidget;
use crate::ui::feature_toggles::menu_settings::FeatureToggleMenuSettingsButtonProps;

/// Dynamic toggle for VPN connections.
pub struct VpnToggles {
    entries: Rc<RefCell<Vec<ToggleEntry>>>,
    #[allow(dead_code)]
    store: Rc<EntityStore>,
    #[allow(dead_code)]
    action_callback: EntityActionCallback,
    #[allow(dead_code)]
    menu_store: Rc<waft_core::menu_state::MenuStore>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VpnSummary {
    active: bool,
    busy: bool,
    details: Option<String>,
}

fn vpn_toggle_activate_target(
    vpn_states: &HashMap<String, entity::network::VpnState>,
    last_active_urn: Option<&str>,
) -> Option<Urn> {
    if let Some(last) = last_active_urn
        && matches!(
            vpn_states.get(last),
            Some(entity::network::VpnState::Disconnected)
        )
    {
        return Urn::parse(last).ok();
    }

    vpn_states.iter().find_map(|(urn, state)| {
        (*state == entity::network::VpnState::Disconnected)
            .then(|| Urn::parse(urn).ok())
            .flatten()
    })
}

fn vpn_toggle_deactivate_targets(
    vpn_states: &HashMap<String, entity::network::VpnState>,
) -> Vec<Urn> {
    vpn_states
        .iter()
        .filter_map(|(urn, state)| {
            matches!(
                state,
                entity::network::VpnState::Connected | entity::network::VpnState::Connecting
            )
            .then(|| Urn::parse(urn).ok())
            .flatten()
        })
        .collect()
}

fn vpn_action_for_state(state: entity::network::VpnState) -> Option<&'static str> {
    match state {
        entity::network::VpnState::Connected => Some("disconnect"),
        entity::network::VpnState::Disconnected => Some("connect"),
        entity::network::VpnState::Connecting | entity::network::VpnState::Disconnecting => None,
    }
}

fn summarize_vpns(vpns: &[(Urn, entity::network::Vpn)]) -> VpnSummary {
    let any_connected = vpns
        .iter()
        .any(|(_, vpn)| vpn.state == entity::network::VpnState::Connected);
    let any_connecting = vpns
        .iter()
        .any(|(_, vpn)| vpn.state == entity::network::VpnState::Connecting);
    let any_transitioning = vpns.iter().any(|(_, vpn)| {
        matches!(
            vpn.state,
            entity::network::VpnState::Connecting | entity::network::VpnState::Disconnecting
        )
    });
    let details = vpns
        .iter()
        .find(|(_, vpn)| vpn.state == entity::network::VpnState::Disconnecting)
        .map(|(_, vpn)| format!("{} — {}", vpn.name, crate::i18n::t("vpn-disconnecting")))
        .or_else(|| {
            vpns.iter()
                .find(|(_, vpn)| vpn.state == entity::network::VpnState::Connecting)
                .map(|(_, vpn)| format!("{} — {}", vpn.name, crate::i18n::t("vpn-connecting")))
        })
        .or_else(|| {
            vpns.iter()
                .find(|(_, vpn)| vpn.state == entity::network::VpnState::Connected)
                .map(|(_, vpn)| vpn.name.clone())
        });

    VpnSummary {
        active: any_connected || any_connecting,
        busy: any_transitioning,
        details,
    }
}

impl VpnToggles {
    pub fn new(
        store: &Rc<EntityStore>,
        action_callback: &EntityActionCallback,
        menu_store: &Rc<waft_core::menu_state::MenuStore>,
        rebuild_callback: &Rc<dyn Fn()>,
    ) -> Self {
        let entries: Rc<RefCell<Vec<ToggleEntry>>> = Rc::new(RefCell::new(Vec::new()));
        let settings_available: Rc<Cell<bool>> = Rc::new(Cell::new(false));

        // Track waft-settings app availability for the settings button.
        let settings_tracker: Rc<SettingsAppTracker> = {
            let entries_ref = entries.clone();
            let settings_available_ref = settings_available.clone();
            Rc::new(SettingsAppTracker::new(store, move |is_available| {
                settings_available_ref.set(is_available);
                let entries = entries_ref.borrow();
                for entry in entries.iter() {
                    if let Some(ref separator) = entry.settings_separator {
                        separator.set_visible(is_available);
                    }
                    if let Some(ref btn) = entry.settings_button {
                        if let Some(ref label) = entry.settings_button_label {
                            btn.update(&FeatureToggleMenuSettingsButtonProps {
                                label: label.clone(),
                                visible: is_available,
                            });
                        }
                        let has_children = !entry.network_rows.borrow().is_empty();
                        entry.toggle.set_expandable(has_children || is_available);
                    }
                }
            }))
        };

        // Subscribe to VPN changes - single consolidated toggle
        {
            let store_ref = store.clone();
            let entries_ref = entries.clone();
            let cb = action_callback.clone();
            let rebuild = rebuild_callback.clone();
            let menu_store_ref = menu_store.clone();

            // Track VPN URNs + current states for click handlers.
            let vpn_states: Rc<RefCell<HashMap<String, entity::network::VpnState>>> =
                Rc::new(RefCell::new(HashMap::new()));
            let last_active_vpn: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

            store.subscribe_type(entity::network::VPN_ENTITY_TYPE, move || {
                let vpns: Vec<(Urn, entity::network::Vpn)> =
                    store_ref.get_entities_typed(entity::network::VPN_ENTITY_TYPE);

                // Update tracked VPN states
                {
                    let mut states = vpn_states.borrow_mut();
                    states.clear();
                    for (urn, vpn) in &vpns {
                        states.insert(urn.as_str().to_string(), vpn.state);
                    }
                }
                if let Some((urn, _)) = vpns.iter().find(|(_, vpn)| {
                    matches!(
                        vpn.state,
                        entity::network::VpnState::Connected
                            | entity::network::VpnState::Connecting
                    )
                }) {
                    *last_active_vpn.borrow_mut() = Some(urn.as_str().to_string());
                } else {
                    // Do not retain a historical target after all VPNs have
                    // disconnected; the next activation should use current
                    // state only.
                    *last_active_vpn.borrow_mut() = None;
                }

                let mut entries_mut = entries_ref.borrow_mut();

                if vpns.is_empty() {
                    // Remove consolidated VPN toggle if no VPNs exist
                    let before_len = entries_mut.len();
                    entries_mut.retain(|entry| entry.urn_str != "vpn-consolidated");
                    if entries_mut.len() != before_len {
                        drop(entries_mut);
                        rebuild();
                    }
                    return;
                }

                let summary = summarize_vpns(&vpns);

                if let Some(entry) = entries_mut.iter().find(|e| e.urn_str == "vpn-consolidated") {
                    // Update existing consolidated toggle
                    entry.toggle.set_active(summary.active);
                    entry.toggle.set_busy(summary.busy);
                    entry.toggle.set_details(summary.details.clone());
                    entry.toggle.set_expandable(!vpns.is_empty());

                    // Update VPN menu rows
                    update_vpn_menu_rows(entry, &vpns, &cb, &vpn_states);
                    entry
                        .toggle
                        .set_expandable(!vpns.is_empty() || settings_available.get());
                } else {
                    // Create consolidated VPN toggle
                    let widget_id = "vpn-toggle-consolidated";
                    let menu_id = menu_id_for_widget(widget_id);

                    let menu = FeatureToggleMenuWidget::new();
                    let toggle = Rc::new(FeatureToggleWidget::new(
                        FeatureToggleProps {
                            active: summary.active,
                            busy: summary.busy,
                            details: summary.details.clone(),
                            expandable: !vpns.is_empty(),
                            icon: "network-vpn-symbolic".to_string(),
                            title: crate::i18n::t("vpn-title"),
                            menu_id: Some(menu_id.clone()),
                            expanded: false,
                        },
                        Some(menu_store_ref.clone()),
                    ));

                    // Toggle click: disconnect ALL connected VPNs
                    let action_cb = cb.clone();
                    let vpn_states_for_click = vpn_states.clone();
                    let last_active_vpn_for_click = last_active_vpn.clone();
                    let menu_id_for_expand = menu_id.clone();
                    let menu_store_for_expand = menu_store_ref.clone();
                    toggle.connect_output(move |output| match output {
                        FeatureToggleOutput::Activate => {
                            if let Some(urn) = vpn_toggle_activate_target(
                                &vpn_states_for_click.borrow(),
                                last_active_vpn_for_click.borrow().as_deref(),
                            ) {
                                action_cb(urn, "connect".to_string(), serde_json::Value::Null);
                            }
                        }
                        FeatureToggleOutput::Deactivate => {
                            for urn in vpn_toggle_deactivate_targets(&vpn_states_for_click.borrow())
                            {
                                action_cb(urn, "disconnect".to_string(), serde_json::Value::Null);
                            }
                        }
                        FeatureToggleOutput::ExpandToggle(_) => {
                            toggle_menu(&menu_store_for_expand, &menu_id_for_expand);
                        }
                    });

                    // Settings button (opens the VPN page in waft-settings),
                    // kept as the last menu item under a separator.
                    let has_settings = settings_tracker.is_available();
                    let settings_label = crate::i18n::t("vpn-settings-button");
                    let settings_separator = gtk::Separator::new(gtk::Orientation::Horizontal);
                    settings_separator.set_visible(has_settings);
                    menu.append(&settings_separator);
                    let settings_button = settings_tracker.build_settings_button(
                        &cb,
                        "vpn",
                        settings_label.clone(),
                        has_settings,
                    );
                    menu.append(&settings_button.widget());

                    let entry = ToggleEntry {
                        urn_str: "vpn-consolidated".to_string(),
                        toggle,
                        menu,
                        network_rows: RefCell::new(Vec::new()),
                        info_rows: RefCell::new(Vec::new()),
                        weight: 160,
                        connected: Rc::new(Cell::new(summary.active)),
                        settings_button: Some(settings_button),
                        settings_button_label: Some(settings_label),
                        settings_separator: Some(settings_separator),
                    };

                    // Populate VPN menu rows
                    update_vpn_menu_rows(&entry, &vpns, &cb, &vpn_states);

                    entries_mut.push(entry);
                    drop(entries_mut);
                    rebuild();
                }
            });
        }

        Self {
            entries,
            store: store.clone(),
            action_callback: action_callback.clone(),
            menu_store: menu_store.clone(),
        }
    }

    /// Return all current toggles as feature toggle widgets for the grid.
    pub fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>> {
        self.entries
            .borrow()
            .iter()
            .map(|entry| {
                Rc::new(WidgetFeatureToggle {
                    id: format!("vpn-toggle-{}", entry.urn_str),
                    weight: entry.weight,
                    toggle: (*entry.toggle).clone(),
                    menu: Some(entry.menu.widget().clone()),
                })
            })
            .collect()
    }
}

/// Update VPN menu rows inside the consolidated VPN toggle.
///
/// Uses ConnectionRow widgets with incremental updates instead of
/// full drain+recreate.
fn update_vpn_menu_rows(
    entry: &ToggleEntry,
    vpns: &[(Urn, entity::network::Vpn)],
    action_callback: &EntityActionCallback,
    vpn_states: &Rc<RefCell<HashMap<String, entity::network::VpnState>>>,
) {
    let mut network_rows = entry.network_rows.borrow_mut();

    // Remove rows for VPNs that no longer exist
    let current_vpn_urns: Vec<String> = vpns
        .iter()
        .map(|(urn, _)| urn.as_str().to_string())
        .collect();
    network_rows.retain(|row| {
        if current_vpn_urns.iter().any(|u| u == row.urn_str()) {
            true
        } else {
            row.remove_from(entry.menu.root());
            false
        }
    });

    // Update existing or create new rows
    for (vpn_urn, vpn) in vpns {
        let vpn_urn_str = vpn_urn.as_str().to_string();
        let active = vpn.state == entity::network::VpnState::Connected;
        let transitioning = matches!(
            vpn.state,
            entity::network::VpnState::Connecting | entity::network::VpnState::Disconnecting
        );

        if let Some(existing) = network_rows.iter().find(|r| r.urn_str() == vpn_urn_str) {
            // Update existing ConnectionRow
            if let NetworkRow::Connection { row, .. } = existing {
                row.update(&ConnectionRowProps {
                    name: vpn.name.clone(),
                    active,
                    transitioning,
                    icon: Some(vpn_icon_name(&vpn.vpn_type)),
                });
            }
        } else {
            // Create new ConnectionRow
            let conn_row = Rc::new(ConnectionRow::build(&ConnectionRowProps {
                name: vpn.name.clone(),
                active,
                transitioning,
                icon: Some(vpn_icon_name(&vpn.vpn_type)),
            }));

            let action_cb = action_callback.clone();
            let urn_for_click = vpn_urn.clone();
            let vpn_states_for_click = vpn_states.clone();
            conn_row.connect_output(move |ConnectionRowOutput::Toggle| {
                let current_state = vpn_states_for_click
                    .borrow()
                    .get(urn_for_click.as_str())
                    .copied()
                    .unwrap_or(entity::network::VpnState::Disconnected);
                let Some(action) = vpn_action_for_state(current_state) else {
                    return;
                };
                action_cb(
                    urn_for_click.clone(),
                    action.to_string(),
                    serde_json::Value::Null,
                );
            });

            // Insert after the last network row so the separator and the
            // settings button stay at the bottom of the menu.
            let sibling = network_rows.last().map(|r| match r {
                NetworkRow::Connection { row, .. } => row.widget(),
                NetworkRow::WifiNetwork { row, .. } => row.widget(),
                NetworkRow::Plain { root, .. } => root.clone().upcast(),
            });
            entry
                .menu
                .insert_child_after(&conn_row.widget(), sibling.as_ref());

            network_rows.push(NetworkRow::Connection {
                urn_str: vpn_urn_str,
                row: conn_row,
            });
        }
    }
}

/// Determine the icon name for a VPN connection based on its type.
fn vpn_icon_name(vpn_type: &entity::network::VpnType) -> String {
    match vpn_type {
        entity::network::VpnType::Wireguard => "network-vpn-symbolic".to_string(),
        entity::network::VpnType::Vpn => "network-vpn-symbolic".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_vpn(name: &str, state: entity::network::VpnState) -> (Urn, entity::network::Vpn) {
        (
            Urn::new("networkmanager", entity::network::VPN_ENTITY_TYPE, name),
            entity::network::Vpn {
                name: name.to_string(),
                state,
                vpn_type: entity::network::VpnType::Wireguard,
                netbird: None,
                autoconnect: None,
                wg_address: None,
                wg_dns: None,
                wg_mtu: None,
                wg_endpoint: None,
                wg_allowed_ips: None,
                wg_keepalive: None,
            },
        )
    }

    #[test]
    fn aggregate_summary_locks_global_toggle_during_transition() {
        let vpns = vec![
            make_vpn("demo", entity::network::VpnState::Disconnecting),
            make_vpn("office", entity::network::VpnState::Connected),
        ];

        let summary = summarize_vpns(&vpns);

        assert!(summary.active);
        assert!(
            summary.busy,
            "the global toggle must block duplicate actions"
        );
        assert_eq!(
            summary.details,
            Some(format!("demo — {}", crate::i18n::t("vpn-disconnecting")))
        );
    }

    #[test]
    fn aggregate_summary_marks_connecting_as_active() {
        let vpns = vec![make_vpn("demo", entity::network::VpnState::Connecting)];
        let summary = summarize_vpns(&vpns);
        assert!(summary.active);
        assert_eq!(
            summary.details,
            Some(format!("demo — {}", crate::i18n::t("vpn-connecting")))
        );
    }

    #[test]
    fn action_selection_is_per_vpn_state() {
        assert_eq!(
            vpn_action_for_state(entity::network::VpnState::Disconnected),
            Some("connect")
        );
        assert_eq!(
            vpn_action_for_state(entity::network::VpnState::Connected),
            Some("disconnect")
        );
        assert_eq!(
            vpn_action_for_state(entity::network::VpnState::Connecting),
            None
        );
        assert_eq!(
            vpn_action_for_state(entity::network::VpnState::Disconnecting),
            None
        );
    }

    #[test]
    fn consolidated_toggle_reconnects_last_active_vpn_first() {
        let states = HashMap::from([
            (
                Urn::new("networkmanager", entity::network::VPN_ENTITY_TYPE, "demo")
                    .as_str()
                    .to_string(),
                entity::network::VpnState::Disconnected,
            ),
            (
                Urn::new("networkmanager", entity::network::VPN_ENTITY_TYPE, "home")
                    .as_str()
                    .to_string(),
                entity::network::VpnState::Disconnected,
            ),
        ]);
        let target = vpn_toggle_activate_target(
            &states,
            Some(Urn::new("networkmanager", entity::network::VPN_ENTITY_TYPE, "home").as_str()),
        )
        .expect("target");
        assert_eq!(target.id(), "home");
    }

    #[test]
    fn consolidated_toggle_disconnects_connected_and_connecting_vpns() {
        let states = HashMap::from([
            (
                Urn::new("networkmanager", entity::network::VPN_ENTITY_TYPE, "demo")
                    .as_str()
                    .to_string(),
                entity::network::VpnState::Connected,
            ),
            (
                Urn::new("networkmanager", entity::network::VPN_ENTITY_TYPE, "home")
                    .as_str()
                    .to_string(),
                entity::network::VpnState::Connecting,
            ),
            (
                Urn::new("networkmanager", entity::network::VPN_ENTITY_TYPE, "lab")
                    .as_str()
                    .to_string(),
                entity::network::VpnState::Disconnected,
            ),
        ]);
        let targets = vpn_toggle_deactivate_targets(&states);
        assert_eq!(targets.len(), 2);
    }

    #[test]
    fn repeated_vpn_clicks_are_coalesced_before_state_update() {
        let urn = Urn::new("networkmanager", entity::network::VPN_ENTITY_TYPE, "office");
        let dispatched = Rc::new(Cell::new(0));
        let dispatched_ref = dispatched.clone();
        let raw: EntityActionCallback = Rc::new(move |_, _, _| {
            dispatched_ref.set(dispatched_ref.get() + 1);
            Some(uuid::Uuid::new_v4())
        });
        let callback = waft_client::ActionGate::new().wrap(&raw);

        for _ in 0..3 {
            callback(
                urn.clone(),
                "disconnect".to_string(),
                serde_json::Value::Null,
            );
        }

        assert_eq!(dispatched.get(), 1);
    }

    #[test]
    fn repeated_global_vpn_clicks_are_coalesced_per_target() {
        let urn = Urn::new("networkmanager", entity::network::VPN_ENTITY_TYPE, "office");
        let dispatched = Rc::new(Cell::new(0));
        let dispatched_ref = dispatched.clone();
        let raw: EntityActionCallback = Rc::new(move |_, _, _| {
            dispatched_ref.set(dispatched_ref.get() + 1);
            Some(uuid::Uuid::new_v4())
        });
        let callback = waft_client::ActionGate::new().wrap(&raw);

        for _ in 0..3 {
            callback(
                urn.clone(),
                "disconnect".to_string(),
                serde_json::Value::Null,
            );
        }

        assert_eq!(dispatched.get(), 1);
    }
}
