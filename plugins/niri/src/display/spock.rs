use super::*;
use crate::config::{modify_keyboard_layouts, write_niri_config_with_backup};
use serde_json::json;
use std::fs;
#[path = "../../../../spec/trace.rs"]
mod trace;
fn check(name: &str, step: &str, accepted: bool, intact: bool) {
    let mut t = trace::Trace::new(name);
    t.record("init", json!([]), json!({"accepted":false,"intact":true}));
    t.record(
        step,
        json!([]),
        json!({"accepted":accepted,"intact":intact}),
    );
    assert_eq!((accepted, intact), (step == "apply", true));
}
fn snapshot(current: Option<usize>) -> DisplayOutputState {
    let response:NiriOutputsResponse=serde_json::from_value(json!({"DP-1":{"name":"DP-1","make":"Fixture","model":"Panel","modes":[{"width":1920,"height":1080,"refresh_rate":60000,"is_preferred":true},{"width":2560,"height":1440,"refresh_rate":59940,"is_preferred":false}],"current_mode":current,"logical":current.map(|_|json!({"x":-2048,"y":0,"scale":1.25,"transform":"Normal"})),"vrr_supported":false,"vrr_enabled":false}})).unwrap();
    response_to_states(&response).remove("DP-1").unwrap()
}
#[test]
fn mode_selector_becomes_niri_geometry() {
    let state = snapshot(Some(0));
    let mode = mode_argument(&state, 1).unwrap();
    check(
        "monitor_config_mode",
        "apply",
        true,
        mode == "2560x1440@59.940",
    );
}
#[test]
fn fractional_scale_survives_cli_formatting() {
    let scale = scale_argument(1.125);
    check(
        "monitor_config_scale",
        "apply",
        true,
        scale.parse::<f64>() == Ok(1.125),
    );
}
#[test]
fn disabled_is_not_running_first_advertised_mode() {
    let output = to_entity(&snapshot(None));
    check(
        "monitor_config_disabled",
        "apply",
        true,
        !output.enabled
            && output.available_modes.len() == 2
            && output.current_mode.width == 0
            && output.current_mode.refresh_rate == 0.0,
    );
}
const ORIGINAL: &str = "output \"DP-1\" {\n    position x=-2048 y=120\n    scale 1.25\n}\noutput \"eDP-1\" {\n    position x=0 y=0\n}\ninput {\n    keyboard {\n        xkb {\n            layout \"us\"\n        }\n    }\n}\n";
fn edited() -> kdl::KdlDocument {
    modify_keyboard_layouts(ORIGINAL.parse().unwrap(), &["us".into(), "cz".into()]).unwrap()
}
#[test]
fn negative_position_and_second_output_survive_edit() {
    let doc = edited();
    let outputs: Vec<_> = doc
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "output")
        .map(ToString::to_string)
        .collect();
    check(
        "monitor_config_position",
        "apply",
        true,
        outputs.len() == 2
            && outputs[0].contains("x=-2048 y=120")
            && outputs[1].contains("x=0 y=0"),
    );
}
#[test]
fn backup_retains_original_monitor_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.kdl");
    fs::write(&path, ORIGINAL).unwrap();
    let result = write_niri_config_with_backup(&path, &edited());
    let saved = fs::read_to_string(&path).unwrap();
    check(
        "monitor_config_backup",
        "apply",
        result.is_ok(),
        fs::read_to_string(path.with_extension("kdl.backup")).unwrap() == ORIGINAL
            && saved.contains("x=-2048 y=120")
            && saved.contains("us,cz")
            && saved.parse::<kdl::KdlDocument>().is_ok(),
    );
}
#[test]
fn failed_backup_preserves_output_layout() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.kdl");
    fs::write(&path, ORIGINAL).unwrap();
    fs::create_dir(path.with_extension("kdl.backup")).unwrap();
    let result = write_niri_config_with_backup(&path, &edited());
    check(
        "monitor_config_reject",
        "reject",
        result.is_ok(),
        fs::read_to_string(path).unwrap() == ORIGINAL,
    );
}
