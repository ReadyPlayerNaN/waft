use super::*;
use serde_json::json;
#[path = "../../../../../spec/trace.rs"]
mod trace;

#[test]
fn environment_edit_preserves_assignment_boundaries() {
    let mut trace = trace::Trace::new("timer_environment_edit");
    let expected = vec![
        ("TITLE".into(), "two words".into()),
        ("QUERY".into(), "id=42".into()),
        ("EMPTY".into(), String::new()),
    ];
    let rendered = format_environment(&expected);
    let mut saved = expected.clone();
    for (step, text) in [
        ("init", "A=1"),
        ("reopen", rendered.as_str()),
        ("incomplete", "A=1 broken"),
        ("repair", rendered.as_str()),
    ] {
        let valid = valid_environment(text);
        if step != "init" && valid {
            saved = parse_env_vars(text).expect("validated environment");
        }
        trace.record(
            step,
            json!([]),
            json!({"valid":valid,"intact":saved==expected}),
        );
        assert_eq!(valid, step != "incomplete");
        assert_eq!(saved, expected);
    }
}

fn check_limit(name: &str, validate: fn(&str) -> bool, inputs: &[(&str, &str)]) {
    let mut trace = trace::Trace::new(name);
    let mut wrong = vec![];
    for &(step, text) in inputs {
        let invalid = step == "reject";
        let accepted = validate(text);
        trace.record(
            step,
            json!([]),
            json!({"invalid":invalid,"accepted":accepted}),
        );
        if invalid == accepted {
            wrong.push(text);
        }
    }
    assert!(wrong.is_empty(), "misclassified: {wrong:?}");
}

#[test]
fn quota_enforces_finite_percent_and_documented_integer_bound() {
    check_limit(
        "timer_limit_cpu",
        is_valid_cpu_quota,
        &[
            ("init", "50%"),
            ("reject", "inf%"),
            ("reject", "1000001"),
            ("reject", "0%"),
            ("correct", "1000000"),
            ("correct", "125.5%"),
        ],
    );
}

#[test]
fn memory_rejects_nonfinite_sizes_but_accepts_infinity_keyword() {
    check_limit(
        "timer_limit_memory",
        is_valid_memory_size,
        &[
            ("init", "512M"),
            ("reject", "1e999G"),
            ("reject", "-1M"),
            ("correct", "infinity"),
            ("correct", "1.5GB"),
        ],
    );
}
