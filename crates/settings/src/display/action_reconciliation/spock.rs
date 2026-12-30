use super::*;
use serde_json::json;
use std::cell::Cell;
use uuid::Uuid;
use waft_protocol::{AppNotification, Urn};
#[path = "../../../../../spec/trace.rs"]
mod trace;

#[test]
fn partial_success_disconnect_and_late_error_reconcile_once() {
    let store = Rc::new(EntityStore::new());
    let dispatch: EntityActionCallback = Rc::new(|_, _, _| Some(Uuid::new_v4()));
    let calls = Rc::new(Cell::new(0u32));
    let count = calls.clone();
    let callback = reconciled_actions(
        &store,
        &dispatch,
        Rc::new(move || count.set(count.get() + 1)),
    );
    let send = |output| {
        callback(
            Urn::new("fixture", "display", output),
            "toggle".into(),
            json!({}),
        )
        .expect("accepted")
    };
    let first = send("one");
    let second = send("two");
    let mut outstanding = HashSet::from([first, second]);
    let mut trace = trace::Trace::new("display_pending_disconnect");
    let mut observe = |step, pending: usize| {
        trace.record(
            step,
            json!([]),
            json!({"pending":pending,"reconciled":calls.get()}),
        );
        assert_eq!(calls.get(), u32::from(pending == 0));
    };
    observe("init", outstanding.len());
    store.handle_notification(AppNotification::ActionSuccess {
        action_id: first,
        data: None,
    });
    outstanding.remove(&first);
    observe("success", outstanding.len());
    store.handle_disconnect();
    outstanding.clear();
    observe("disconnect", outstanding.len());
    store.handle_notification(AppNotification::ActionError {
        action_id: second,
        error: "late".into(),
        error_details: None,
    });
    observe("late_error", outstanding.len());
    store.handle_disconnect();
    observe("disconnect", outstanding.len());
}
