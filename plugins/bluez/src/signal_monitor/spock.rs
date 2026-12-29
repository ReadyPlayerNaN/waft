use super::*;
use serde_json::json;
use zbus::zvariant::OwnedObjectPath;

#[path = "../../../../spec/trace.rs"]
mod trace;

const FIRST: &str = "/org/bluez/hci1";
const SECOND: &str = "/org/bluez/hci10";
const DEVICE: &str = "/org/bluez/hci10/dev_00_11_22_33_44_55";

fn object(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).expect("object path")
}

fn interfaces(name: &str) -> HashMap<String, HashMap<String, OwnedValue>> {
    HashMap::from([(name.into(), HashMap::new())])
}

fn snapshot(headset: bool) -> State {
    let mut objects = HashMap::from([
        (object(FIRST), interfaces(IFACE_ADAPTER1)),
        (object(SECOND), interfaces(IFACE_ADAPTER1)),
    ]);
    if headset {
        objects.insert(object(DEVICE), interfaces(IFACE_DEVICE1));
    }
    dbus::state_from_objects(&objects)
}

fn added(path: &str, iface: &str) -> zbus::Message {
    zbus::Message::signal("/", IFACE_OBJECT_MANAGER, "InterfacesAdded")
        .expect("signal")
        .build(&(object(path), interfaces(iface)))
        .expect("body")
}

fn observe(trace: &mut trace::Trace, action: &str, state: &State) -> (bool, usize, usize) {
    let first = state
        .adapters
        .iter()
        .find(|a| a.path == FIRST)
        .expect("first adapter");
    let second = state.adapters.iter().find(|a| a.path == SECOND);
    let count = second.map_or(0, |a| a.devices.len());
    trace.record(action, json!([]), json!({"adapter":second.is_some(), "headset":count>0, "misplaced":!first.devices.is_empty()}));
    (second.is_some(), count, first.devices.len())
}

#[test]
fn snapshot_matches_parent_path_component() {
    let mut trace = trace::Trace::new("bluez_tree_snapshot");
    observe(&mut trace, "init", &snapshot(false));
    assert_eq!(observe(&mut trace, "attach", &snapshot(true)), (true, 1, 0));
}

#[test]
fn signal_matches_parent_path_component() {
    let mut trace = trace::Trace::new("bluez_tree_signal");
    let state = Arc::new(StdMutex::new(snapshot(false)));
    observe(&mut trace, "init", &state.lock_or_recover());
    let event = added(DEVICE, IFACE_DEVICE1);
    assert!(handle_interfaces_added(&state, &event));
    assert!(!handle_interfaces_added(&state, &event));
    assert_eq!(
        observe(&mut trace, "attach", &state.lock_or_recover()),
        (true, 1, 0)
    );
}

#[test]
fn unplug_and_replug_adapter_drops_old_children() {
    let mut trace = trace::Trace::new("bluez_tree_hotplug");
    let state = Arc::new(StdMutex::new(snapshot(false)));
    observe(&mut trace, "init", &state.lock_or_recover());
    handle_interfaces_added(&state, &added(DEVICE, IFACE_DEVICE1));
    observe(&mut trace, "attach", &state.lock_or_recover());
    let remove = zbus::Message::signal("/", IFACE_OBJECT_MANAGER, "InterfacesRemoved")
        .expect("signal")
        .build(&(object(SECOND), vec![IFACE_ADAPTER1]))
        .expect("body");
    let removed = handle_interfaces_removed(&state, &remove);
    let unplug = observe(&mut trace, "unplug", &state.lock_or_recover());
    let inserted = handle_interfaces_added(&state, &added(SECOND, IFACE_ADAPTER1));
    let replug = observe(&mut trace, "replug", &state.lock_or_recover());
    assert!(removed && inserted);
    assert_eq!(unplug, (false, 0, 0));
    assert_eq!(replug, (true, 0, 0));
}

const BATTERY: &str = "org.bluez.Battery1";
fn percentage(value: u8) -> HashMap<String, OwnedValue> {
    HashMap::from([("Percentage".into(), OwnedValue::from(value))])
}
fn charge(trace: &mut trace::Trace, step: &str, state: &State, expected: Option<u8>) {
    let device = state
        .adapters
        .iter()
        .flat_map(|a| &a.devices)
        .find(|d| d.path == DEVICE);
    let level = device.and_then(|d| d.battery_percentage);
    trace.record(
        step,
        json!([]),
        json!({"device":device.is_some(), "level":level.map_or(-1,i16::from)}),
    );
    assert!(device.is_some());
    assert_eq!(level, expected);
}

#[test]
fn battery_snapshot_includes_empty_batteries() {
    let mut trace = trace::Trace::new("bluez_charge_snapshot");
    charge(&mut trace, "init", &snapshot(true), None);
    for (step, level) in [("report", 80), ("empty", 0)] {
        let mut device = interfaces(IFACE_DEVICE1);
        device.insert(BATTERY.into(), percentage(level));
        let objects = HashMap::from([
            (object(SECOND), interfaces(IFACE_ADAPTER1)),
            (object(DEVICE), device),
        ]);
        charge(
            &mut trace,
            step,
            &dbus::state_from_objects(&objects),
            Some(level),
        );
    }
}

#[test]
fn battery_signal_lifecycle_keeps_device() {
    let mut trace = trace::Trace::new("bluez_charge_signals");
    let state = Arc::new(StdMutex::new(snapshot(true)));
    charge(&mut trace, "init", &state.lock_or_recover(), None);
    let props = HashMap::from([(BATTERY, percentage(80))]);
    let msg = zbus::Message::signal("/", IFACE_OBJECT_MANAGER, "InterfacesAdded")
        .expect("signal")
        .build(&(object(DEVICE), props))
        .expect("body");
    let changed = handle_interfaces_added(&state, &msg);
    charge(&mut trace, "report", &state.lock_or_recover(), Some(80));
    assert!(changed);
    assert!(!handle_interfaces_added(&state, &msg));
    assert!(handle_properties(
        &state,
        DEVICE,
        BATTERY,
        &percentage(0),
        &[]
    ));
    charge(&mut trace, "empty", &state.lock_or_recover(), Some(0));
    assert!(handle_properties(
        &state,
        DEVICE,
        BATTERY,
        &HashMap::new(),
        &["Percentage".into()]
    ));
    charge(&mut trace, "withdraw", &state.lock_or_recover(), None);
    assert!(handle_interfaces_added(&state, &msg));
    charge(&mut trace, "report", &state.lock_or_recover(), Some(80));
    let removed = zbus::Message::signal("/", IFACE_OBJECT_MANAGER, "InterfacesRemoved")
        .expect("signal")
        .build(&(object(DEVICE), vec![BATTERY]))
        .expect("body");
    assert!(handle_interfaces_removed(&state, &removed));
    charge(&mut trace, "withdraw", &state.lock_or_recover(), None);
}
