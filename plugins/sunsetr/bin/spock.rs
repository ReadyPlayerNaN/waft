use super::*;
use serde_json::json;
use waft_protocol::entity::display::FieldState;
#[path = "../../../spec/trace.rs"]
mod trace;

#[test]
fn mode_switch_preserves_inactive_values() {
    let mut trace = trace::Trace::new("night_mode_switch");
    let mut values = HashMap::from([
        ("static_temp".into(), "3300".into()),
        ("sunrise".into(), "07:30".into()),
        ("latitude".into(), "50".into()),
    ]);
    for (step, mode) in [
        ("init", "geo"),
        ("schedule", "center"),
        ("constant", "static"),
        ("automatic", "geo"),
    ] {
        values.insert("transition_mode".into(), mode.into());
        let entity = sunsetr_config::build_config_entity("default", &values);
        let editable = |key: &str| entity.field_state[key] == FieldState::Editable;
        let saved =
            entity.static_temp == "3300" && entity.sunrise == "07:30" && entity.latitude == "50";
        trace.record(step, json!([]), json!({"geo":editable("latitude"),"manual":editable("sunrise"),"fixed":editable("static_temp"),"saved":saved}));
        assert_eq!(editable("latitude"), mode == "geo");
        assert_eq!(editable("sunrise"), mode == "center");
        assert_eq!(editable("static_temp"), mode == "static");
        assert!(saved);
    }
}

#[test]
fn malformed_time_does_not_interrupt_follow_events() {
    let mut trace = trace::Trace::new("night_clock_unicode");
    let mut state = SunsetrState::default();
    for (step, time, expected) in [
        ("init", "19:34:00Z", Some("19:34")),
        ("malformed", "19:3é", None),
        ("refresh", "06:12:00Z", Some("06:12")),
    ] {
        let event = SunsetrJsonEvent {
            period: Some("day".into()),
            next_period: Some(format!("2026-03-20T{time}")),
            to_period: None,
            active_preset: None,
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            apply_follow_event(&mut state, &event)
        }));
        trace.record(step, json!([]), json!({"running":result.is_ok() && state.active, "valid":state.next_transition.is_some()}));
        assert!(result.expect("follow event"));
        assert_eq!(state.next_transition.as_deref(), expected);
    }
}
