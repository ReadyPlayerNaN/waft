use super::*;
use serde_json::json;
use zbus::zvariant::OwnedValue;
#[path = "../../../../spec/trace.rs"]
mod trace;

type Peer = HashMap<String, OwnedValue>;

fn exercise(name: &str, changes: &[(&str, serde_json::Value)]) {
    let initial = vec![
        tests::wg_peer("first.example:1000", vec!["10.1.0.0/16"], 5),
        tests::wg_peer("second.example:2000", vec!["10.2.0.0/16"], 30),
    ];
    let mut profile = tests::raw_with(&[], Some(initial.clone()));
    let mut trace = trace::Trace::new(name);
    let mut observe = |step, peers: &[Peer], accepted: bool| {
        let preserved = peers.get(1) == initial.get(1);
        trace.record(
            step,
            json!([]),
            json!({"peers":peers.len(),"preserved":preserved,"accepted":accepted}),
        );
        assert!(preserved);
    };
    observe("init", &initial, false);
    for (step, params) in changes {
        let update = parse_wg_settings_update(params);
        let result = build_wg_settings_overlay(&profile, &update);
        let accepted = result.is_ok();
        if let Ok(overlay) = result {
            for (section, values) in overlay {
                profile.entry(section).or_default().extend(values);
            }
        }
        let peers =
            Vec::<Peer>::try_from(profile["wireguard"]["peers"].clone()).expect("peer list");
        observe(step, &peers, accepted);
        assert_eq!(accepted, *step != "invalid");
        if *step == "edit_first" {
            assert_eq!(
                owned_str(&peers[0]["endpoint"]).as_deref(),
                Some("changed.example:3000")
            );
        }
    }
}

#[test]
fn changing_first_peer_preserves_other_peers() {
    exercise(
        "vpn_edit_peers",
        &[("edit_first", json!({"endpoint":"changed.example:3000"}))],
    );
}

#[test]
fn incomplete_ipv4_edits_do_not_replace_settings() {
    exercise(
        "vpn_edit_ipv4",
        &[
            ("valid", json!({"address":"10.0.0.1/24", "dns":"192.0.2.1"})),
            ("invalid", json!({"address":"10..0.0.1/24"})),
            ("invalid", json!({"dns":"192.0.2.1,invalid"})),
            ("valid", json!({"dns":""})),
        ],
    );
}
