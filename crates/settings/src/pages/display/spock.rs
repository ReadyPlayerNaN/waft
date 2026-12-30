use super::*;
use serde_json::json;
#[path = "../../../../../spec/trace.rs"]
mod trace;
fn output() -> Urn {
    Urn::new("niri", "display-output", "DP-1")
}
fn replay(name: &str, steps: &[(bool, Option<&str>)]) {
    let mut t = trace::Trace::new(name);
    let mut current = RowTargets::default();
    t.record(
        "init",
        json!([]),
        json!({"output":false,"slider":false,"stale":false}),
    );
    for &(present, device) in steps {
        let desired = RowTargets {
            output: present.then(output),
            slider: device.map(|id| Urn::new("brightness", "display", id)),
        };
        if current == RowTargets::default() || !current.reuse(&desired) {
            current = desired.clone();
        }
        t.record("snapshot",json!([present,device.is_some()]),json!({"output":current.output.is_some(),"slider":current.slider.is_some(),"stale":current!=desired}));
        assert_eq!(current, desired);
    }
}
#[test]
fn brightness_arrives_after_output() {
    replay("monitor_rows_late", &[(true, None), (true, Some("ddc:1"))]);
}
#[test]
fn output_arrives_after_brightness() {
    replay(
        "monitor_rows_promote",
        &[(false, Some("ddc:1")), (true, Some("ddc:1"))],
    );
}
#[test]
fn output_removed_before_slider() {
    replay(
        "monitor_rows_demote",
        &[(true, Some("ddc:1")), (false, Some("ddc:1"))],
    );
}
#[test]
fn reenumerated_device_replaces_drag_target() {
    replay(
        "monitor_rows_rebind",
        &[(true, Some("ddc:1")), (true, Some("ddc:2")), (true, None)],
    );
}
#[test]
fn unplug_rolls_back_only_departed_pending_changes() {
    let mut t = trace::Trace::new("monitor_rows_pending");
    t.record(
        "init",
        json!([]),
        json!({"output":false,"slider":false,"stale":false}),
    );
    let other = Urn::new("niri", "display-output", "eDP-1");
    let mut pending = HashMap::new();
    for urn in [output(), other.clone()] {
        pending.insert(
            urn.as_str().to_string(),
            PendingOutputChanges {
                scale: Some(1.25),
                ..Default::default()
            },
        );
    }
    retain_live_changes(&mut pending, std::iter::once(&other));
    let stale = pending.contains_key(output().as_str());
    let preserved = pending.get(other.as_str()).and_then(|p| p.scale) == Some(1.25);
    t.record(
        "snapshot",
        json!([false, false]),
        json!({"output":false,"slider":false,"stale":stale||!preserved}),
    );
    assert!(preserved && !stale);
}
