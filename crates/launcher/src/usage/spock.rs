use super::*;
use serde_json::json;
#[path = "../../../../spec/trace.rs"]
mod trace;

#[test]
fn saturated_launch_count_survives_reload_and_next_launch() {
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path().join("usage.json");
    let id = "fixture/app/editor";
    let mut usage = UsageMap::from([(
        id.into(),
        AppUsage {
            launches: u64::MAX - 1,
            last_used_secs: 0,
        },
    )]);
    let mut trace = trace::Trace::new("launch_count_limit");
    for step in ["init", "record", "reload", "record", "reload"] {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match step {
            "record" => record_launch_in(&mut usage, id),
            "reload" => {
                save_usage_to(&path, &usage).expect("save");
                usage = load_usage_from(&path);
            }
            _ => {}
        }));
        let maximum = usage[id].launches == u64::MAX;
        trace.record(
            step,
            json!([]),
            json!({"maximum":maximum,"completed":result.is_ok()}),
        );
        result.expect("counter must not panic");
        assert_eq!(maximum, step != "init");
        if step != "init" {
            assert!(usage[id].last_used_secs > 0);
        }
    }
}
