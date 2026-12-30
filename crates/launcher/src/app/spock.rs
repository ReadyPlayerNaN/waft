use super::*;
mod live;
use crate::usage::load_usage_from;
use serde_json::json;

#[path = "../../../../spec/trace.rs"]
mod trace;

#[test]
fn dropping_launcher_releases_subscribed_store() {
    let mut trace = trace::Trace::new("client_soak_launcher");
    let store = Rc::new(EntityStore::new());
    let weak = Rc::downgrade(&store);
    trace.record(
        "init",
        json!([]),
        json!({"active":false,"clean":store.subscribed_types().is_empty()}),
    );
    let index = Rc::new(RefCell::new(SearchIndex::new()));
    let callback = index.clone();
    subscribe_live(&store, entity::app::ENTITY_TYPE, move |s| {
        callback.borrow_mut().rebuild_apps(s)
    });
    for i in 0..128 {
        store.handle_notification(waft_protocol::AppNotification::EntityUpdated{urn:Urn::new("fixture","app","one"),entity_type:None,data:json!({"name":format!("App {i}"),"icon":"fixture","keywords":[],"available":true})});
    }
    let clean = index.borrow().apps.len() == 1 && index.borrow().apps[0].app.name == "App 127";
    trace.record("batch", json!([]), json!({"active":true,"clean":clean}));
    assert!(clean);
    drop(store);
    let released = weak.upgrade().is_none() && Rc::strong_count(&index) == 1;
    trace.record(
        "drop_owner",
        json!([]),
        json!({"active":false,"clean":released}),
    );
    assert!(released);
}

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
