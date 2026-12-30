use super::*;
use serde_json::json;
#[path = "../../../../../spec/trace.rs"]
mod trace;

#[test]
fn picker_preserves_precision_and_timezone() {
    let mut trace = trace::Trace::new("timer_calendar_precision");
    let mut lost = vec![];
    for (step, text) in [
        ("init", "*-*-* 06:15:00"),
        ("precise", "*-*-* 06:15:42"),
        ("precise", "Mon,Fri *-*-* 19:45:00 UTC"),
        ("precise", "*-*-31 23:59:30"),
        ("simple", "Mon,Fri *-*-* 19:45:00"),
    ] {
        let parsed = parse_spec(text);
        let custom = matches!(parsed, ParsedSpec::Custom(_));
        let intact = match parsed {
            ParsedSpec::Custom(raw) => raw == text,
            ParsedSpec::Daily(6, 15) => text == "*-*-* 06:15:00",
            ParsedSpec::Weekly(days, 19, 45) => {
                days == [true, false, false, false, true, false, false]
                    && text == "Mon,Fri *-*-* 19:45:00"
            }
            _ => false,
        };
        trace.record(step, json!([]), json!({"custom":custom,"intact":intact}));
        if !intact || custom != (step == "precise") {
            lost.push(text);
        }
    }
    assert!(lost.is_empty(), "not preserved: {lost:?}");
}
