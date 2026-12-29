use super::*;
use crate::plugin::wifi_adapter_to_entities;
use crate::state::{AccessPointInfo, WiFiAdapterState};
use serde_json::json;
use waft_plugin::entity::network::SecurityType;

#[path = "../../../../spec/trace.rs"]
mod trace;

fn ap(ssid: &str) -> AccessPointInfo {
    AccessPointInfo {
        ssid: ssid.into(),
        strength: 70,
        secure: true,
        known: true,
        ap_path: format!("/fixture/{ssid}"),
        security_type: SecurityType::Wpa2,
        cached_settings: None,
    }
}

fn scan(name: &str, disable: bool) {
    let mut state = NmState {
        wifi_adapters: vec![WiFiAdapterState {
            path: "/fixture/wlan0".into(),
            interface_name: "wlan0".into(),
            enabled: true,
            busy: false,
            active_ssid: Some("Home".into()),
            access_points: vec![ap("Home")],
            scanning: true,
        }],
        ..Default::default()
    };
    let mut trace = trace::Trace::new(name);
    let mut observe = |action, state: &NmState| {
        let rows = wifi_adapter_to_entities(&state.wifi_adapters[0], &None);
        let adapter = &rows[0].data;
        let active = rows[1..]
            .iter()
            .filter(|row| row.data["connected"] == true)
            .count();
        trace.record(action, json!([]), json!({
            "enabled": adapter["enabled"], "scanning": adapter["scanning"],
            "connected": adapter["connected"], "active_rows": active, "other_rows": rows.len()-1-active,
        }));
        (active, rows.len() - 1 - active)
    };
    let revision = state.wifi_revision;
    observe("init", &state);
    if disable {
        let adapter = &mut state.wifi_adapters[0];
        adapter.enabled = false;
        adapter.active_ssid = None;
        adapter.access_points.clear();
        state.wifi_revision += 1;
        observe("disable", &state);
    }
    complete_scan(
        &mut state,
        revision,
        nmrs_adapter::WifiScans::from([("wlan0".into(), vec![ap("Other")])]),
    );
    let expected = if disable { (0, 0) } else { (1, 1) };
    assert_eq!(observe("complete", &state), expected);
    assert_eq!(observe("readback", &state), expected);
    assert!(!state.wifi_adapters[0].scanning);
}

#[test]
fn scan_cannot_hide_active_network() {
    scan("wifi_scan_missing", false);
}

#[test]
fn late_scan_cannot_repopulate_disabled_adapter() {
    scan("wifi_scan_disabled", true);
}

fn radio_pair() -> NmState {
    let wifi_adapters = ["wlan0", "wlan1"]
        .into_iter()
        .map(|name| WiFiAdapterState {
            path: format!("/fixture/{name}"),
            interface_name: name.into(),
            enabled: true,
            busy: false,
            active_ssid: None,
            access_points: vec![],
            scanning: true,
        })
        .collect();
    NmState {
        wifi_adapters,
        ..Default::default()
    }
}

fn local_ap(name: &str, strength: u8) -> AccessPointInfo {
    AccessPointInfo {
        ap_path: format!("/fixture/{name}/Home"),
        strength,
        ..ap("Home")
    }
}

fn observe_scope(trace: &mut trace::Trace, step: &str, state: &NmState, targeted: bool) {
    let local = state.wifi_adapters.iter().all(|a| {
        a.access_points
            .iter()
            .all(|ap| ap.ap_path == format!("{}/Home", a.path))
    });
    let scanned = state
        .wifi_adapters
        .iter()
        .all(|a| a.access_points.len() == 1);
    trace.record(
        step,
        json!([]),
        json!({"scanned":scanned,"local":local,"targeted":targeted}),
    );
    assert!(local && targeted);
}

#[test]
fn deduplicate_only_within_the_same_radio() {
    let mut state = radio_pair();
    let mut trace = trace::Trace::new("wifi_scope_scan");
    observe_scope(&mut trace, "init", &state, true);
    complete_scan(
        &mut state,
        0,
        nmrs_adapter::WifiScans::from([
            ("wlan0".into(), vec![local_ap("wlan0", 90)]),
            (
                "wlan1".into(),
                vec![local_ap("wlan1", 30), local_ap("wlan1", 60)],
            ),
        ]),
    );
    observe_scope(&mut trace, "scan", &state, true);
    assert_eq!(state.wifi_adapters[1].access_points[0].strength, 60);
}

#[test]
fn connect_uses_the_selected_radio_and_its_own_access_point() {
    let mut state = radio_pair();
    let mut trace = trace::Trace::new("wifi_scope_connect");
    observe_scope(&mut trace, "init", &state, true);
    for a in &mut state.wifi_adapters {
        a.access_points.push(local_ap(&a.interface_name, 70));
    }
    observe_scope(&mut trace, "scan", &state, true);
    let (name, path, ap) =
        crate::plugin::wifi_target(&state, Some("wlan1"), "Home").expect("target");
    let targeted = name == "wlan1"
        && path == "/fixture/wlan1"
        && ap.expect("AP").ap_path == "/fixture/wlan1/Home";
    observe_scope(&mut trace, "select_second", &state, targeted);
    assert!(crate::plugin::wifi_target(&state, Some("gone"), "Home").is_err());
}
