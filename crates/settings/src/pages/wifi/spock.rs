use super::*;
use serde_json::json;
#[path = "../../../../../spec/trace.rs"]
mod trace;
#[test]
fn unsaved_connection_remains_visible_until_removal() {
    let mut trace = trace::Trace::new("view_rows_unsaved");
    let urn = Urn::new("networkmanager", "network-adapter", "wlan0").child("wifi-network", "Guest");
    for (step, connected) in [("init", false), ("update", true), ("remove", false)] {
        let mut rows = vec![];
        if step != "remove" {
            rows.push((
                urn.clone(),
                WiFiNetwork {
                    ssid: "Guest".into(),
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
                },
            ));
        }
        let result = available_networks(&rows);
        let visible = !result.is_empty();
        let consistent = result.len() == rows.len()
            && result
                .iter()
                .all(|(id, n)| id == &urn && n.connected == connected);
        trace.record(
            step,
            json!([]),
            json!({"visible":visible,"consistent":consistent}),
        );
        assert!(consistent);
    }
}
