use super::*;
use serde_json::json;
use waft_protocol::AppNotification;
#[path = "../../../../../../../spec/trace.rs"]
mod trace;
#[test]
fn overview_menu_tracks_only_its_own_adapter() {
    let mut trace = trace::Trace::new("view_rows_overview");
    let store = EntityStore::new();
    let adapter = Urn::new("networkmanager", "network-adapter", "wlan1");
    let publish = |parent: &Urn, ssid: &str, connected: bool| {
        let data = entity::network::WiFiNetwork {
            ssid: ssid.into(),
            strength: 77,
            secure: false,
            known: false,
            connected,
            security_type: Default::default(),
            connecting: false,
            autoconnect: None,
            metered: None,
            dns_servers: None,
            ip_method: None,
        };
        store.handle_notification(AppNotification::EntityUpdated {
            urn: parent.child("wifi-network", ssid),
            entity_type: None,
            data: json!(data),
        });
    };
    publish(
        &Urn::new("networkmanager", "network-adapter", "wlan10"),
        "Other",
        true,
    );
    for (step, expected) in [
        ("init", Some("1 networks")),
        ("update", Some("Guest")),
        ("remove", None),
    ] {
        if step == "remove" {
            store.handle_notification(AppNotification::EntityRemoved {
                urn: adapter.child("wifi-network", "Guest"),
                entity_type: None,
            });
        } else {
            publish(&adapter, "Guest", step == "update");
        }
        let networks = store.get_entities_typed(entity::network::WIFI_NETWORK_ENTITY_TYPE);
        let rows: Vec<_> = adapter_rows(adapter.as_str(), &networks)
            .into_iter()
            .cloned()
            .collect();
        let visible = should_be_expandable(rows.len(), false);
        let consistent =
            details_text(&rows).as_deref() == expected && visible == expected.is_some();
        trace.record(
            step,
            json!([]),
            json!({"visible":visible,"consistent":consistent}),
        );
        assert!(consistent);
    }
}
