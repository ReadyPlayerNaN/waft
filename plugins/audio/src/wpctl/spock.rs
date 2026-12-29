use super::*;
use serde_json::json;
#[path = "../../../../spec/trace.rs"]
mod trace;

#[test]
fn default_marker_is_not_part_of_the_node_name() {
    let mut trace = trace::Trace::new("wpctl_label_star");
    for (action, marker, name) in [
        ("init", "", "Headset"),
        ("rename", "", "Head*set"),
        ("mark_default", "*", "Head*set"),
    ] {
        let line = format!("│  {marker} 42. {name} [vol: 0.45 MUTED]");
        let device = parse_device_line(&line, WpctlDeviceKind::Sink).expect("device");
        let intact = device.node_name == name && device.name == name && device.id == "42";
        trace.record(
            action,
            json!([]),
            json!({"selected":device.default,"intact":intact}),
        );
        assert_eq!(device.default, !marker.is_empty());
        assert!(intact && device.muted);
    }
}
