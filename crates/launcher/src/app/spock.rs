use super::*;
use crate::usage::load_usage_from;
use serde_json::json;

#[path = "../../../../spec/trace.rs"]
mod trace;

#[test]
fn closed_action_queue_does_not_inflate_launch_history() {
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path().join("usage.json");
    let usage = Rc::new(RefCell::new(UsageMap::new()));
    let urn = Urn::new("fixture", "app", "editor");
    let (tx, rx) = std::sync::mpsc::channel();
    let mut trace = trace::Trace::new("launch_queue_disconnect");
    let mut observe = |step, queued: u64| {
        let count = |map: &UsageMap| map.get(&urn.to_string()).map_or(0, |u| u.launches);
        let cached = count(&usage.borrow());
        let saved = count(&load_usage_from(&path));
        trace.record(
            step,
            json!([]),
            json!({"queued":queued,"cached":cached,"saved":saved}),
        );
        assert_eq!((cached, saved), (queued, queued));
    };
    observe("init", 0);
    launch_app(&usage, &tx, &urn, Some("demo"), &path);
    let request = rx.try_recv().expect("open request");
    assert_eq!(
        request,
        (urn.clone(), "open".into(), json!({"project":"demo"}))
    );
    observe("send", 1);
    drop(rx);
    launch_app(&usage, &tx, &urn, None, &path);
    observe("rejected", 1);
}
