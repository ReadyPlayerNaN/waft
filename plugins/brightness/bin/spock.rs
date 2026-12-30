use super::*;
use serde_json::json;
#[path = "../../../spec/trace.rs"]
mod trace;
fn probe<T: std::fmt::Debug + PartialEq + ?Sized>(
    name: &str,
    actual: Option<&T>,
    expected: Option<&T>,
) {
    let mut t = trace::Trace::new(name);
    t.record("init", json!([]), json!({"accepted":false,"correct":true}));
    t.record(
        if expected.is_some() {
            "resolve"
        } else {
            "reject"
        },
        json!([]),
        json!({"accepted":actual.is_some(),"correct":actual==expected}),
    );
    assert_eq!(actual, expected);
}
#[test]
fn exact_display_number() {
    probe(
        "monitor_probe_number",
        parse_i2c_bus_for_display(
            1,
            "Display 10\n I2C bus: /dev/i2c-80\nDisplay 1\n I2C bus: /dev/i2c-9",
        )
        .as_ref(),
        Some(&9),
    );
}
#[test]
fn invalid_block_is_not_part_of_previous_display() {
    probe(
        "monitor_probe_invalid",
        parse_i2c_bus_for_display(
            1,
            "Display 1\n Model: USB\nInvalid display\n I2C bus: /dev/i2c-80",
        )
        .as_ref(),
        None,
    );
}
fn drm(name: &str, entries: &[(&str, &str)], expected: Option<&str>) {
    let dir = std::env::temp_dir().join(format!("waft-{name}-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("create DRM fixture directory");
    for (path, status) in entries {
        let entry = dir.join(path);
        std::fs::create_dir_all(&entry).expect("create DRM fixture connector");
        std::fs::write(entry.join("status"), status).expect("seed connector status");
    }
    let actual = backlight_connector_in(&dir, "fixture");
    std::fs::remove_dir_all(&dir).expect("remove DRM fixture directory");
    probe(name, actual.as_deref(), expected);
}
#[test]
fn nested_pci_drm_panel() {
    drm(
        "monitor_probe_nested",
        &[
            ("card0/card0-HDMI-A-1", "connected"),
            ("card0/card0-eDP-1", "connected"),
        ],
        Some("eDP-1"),
    );
}
#[test]
fn disconnected_sole_connector_is_not_a_target() {
    drm(
        "monitor_probe_disconnected",
        &[("card0-eDP-1", "disconnected")],
        None,
    );
}
#[test]
fn malformed_backlight_is_not_a_device() {
    let devices = parse_backlights("panel,backlight,20,20%,100\nbad,backlight,40,40%,unknown");
    let readings: Vec<_> = devices
        .iter()
        .map(|d| (d.id.as_str(), d.brightness))
        .collect();
    probe(
        "monitor_probe_backlight",
        Some(readings.as_slice()),
        Some(&[("backlight:panel", 0.2)]),
    );
}
#[test]
fn ddc_round_trip_uses_reported_maximum() {
    let (value, maximum) = parse_vcp("VCP 10 C 60 240").expect("parse VCP fixture reading");
    probe(
        "monitor_probe_maximum",
        Some(&ddc_value(value, maximum)),
        Some(&60),
    );
}
#[test]
fn unreadable_vcp_does_not_mean_black() {
    probe(
        "monitor_probe_vcp",
        parse_vcp("VCP 10 C unavailable 100").ok().as_ref(),
        None,
    );
}
#[test]
fn stale_target_and_missing_value_do_not_dispatch() {
    let devices = parse_backlights("panel,backlight,20,20%,100");
    let stale = brightness_request(&devices, "ddc:1", &json!({"value":0.7}));
    let missing = brightness_request(&devices, "backlight:panel", &json!({}));
    probe(
        "monitor_probe_request",
        stale.or(missing).ok().as_ref(),
        None,
    );
}
