use super::*;
use crate::EntityStore;
use serde_json::json;
use std::cell::Cell;
use waft_protocol::AppNotification;
#[path = "../../../../spec/trace.rs"]
mod trace;

fn click(cb: &EntityActionCallback) -> Option<Uuid> {
    cb(
        Urn::new("networkmanager", "vpn", "work"),
        "connect".into(),
        json!({}),
    )
}

fn replay(name: &str, steps: &[&str]) {
    let mut trace = trace::Trace::new(name);
    let store = EntityStore::new();
    let gate = ActionGate::new();
    let reset = gate.clone();
    store.on_disconnect(move || reset.clear());
    let release = gate.clone();
    store.on_action_success(move |id, _| release.release(id));
    let sent = Rc::new(Cell::new(0));
    let counter = sent.clone();
    let raw: EntityActionCallback = Rc::new(move |_, _, _| {
        counter.set(counter.get() + 1);
        Some(Uuid::new_v4())
    });
    let normal = gate.wrap(&raw);
    let mut first = None;
    for &step in steps {
        match step {
            "init" => {}
            "send" => {
                let id = click(&normal).expect("admitted");
                first.get_or_insert(id);
            }
            "rejected" => {
                let reject: EntityActionCallback = Rc::new(|_, _, _| None);
                assert!(click(&gate.wrap(&reject)).is_none());
            }
            "nested" => {
                let other = normal.clone();
                let raw = raw.clone();
                let reenter: EntityActionCallback = Rc::new(move |u, a, p| {
                    let _nested = click(&other);
                    raw(u, a, p)
                });
                click(&gate.wrap(&reenter)).expect("outer dispatch");
            }
            "reset_during_send" => {
                let gate_copy = gate.clone();
                let raw = raw.clone();
                let reset: EntityActionCallback = Rc::new(move |u, a, p| {
                    let id = raw(u, a, p);
                    gate_copy.clear();
                    id
                });
                click(&gate.wrap(&reset)).expect("dispatched before disconnect");
            }
            "disconnect" => store.handle_disconnect(),
            "stale_reply" => store.handle_notification(AppNotification::ActionSuccess {
                action_id: first.expect("old id"),
                data: None,
            }),
            _ => unreachable!(),
        }
        let pending = !gate.pending.borrow().is_empty();
        trace.record(
            step,
            json!([]),
            json!({"pending":pending,"sent":sent.get()}),
        );
        assert_eq!(pending, matches!(step, "send" | "nested" | "stale_reply"));
        if step == "nested" {
            assert_eq!(sent.get(), 1);
        }
        if step == "stale_reply" {
            assert!(click(&normal).is_none());
        }
    }
}
#[test]
fn nested_transition_dispatch_is_exclusive() {
    replay("client_gate_nested", &["init", "nested"]);
}
#[test]
fn disconnect_during_callback_does_not_restore_pending() {
    replay("client_gate_reset", &["init", "reset_during_send", "send"]);
}
#[test]
fn local_rejection_allows_retry() {
    replay("client_gate_reject", &["init", "rejected", "send"]);
}
#[test]
fn old_success_cannot_release_reconnected_action() {
    replay(
        "client_gate_late",
        &["init", "send", "disconnect", "send", "stale_reply"],
    );
}

#[test]
fn completed_actions_do_not_accumulate() {
    let mut trace = trace::Trace::new("client_soak_actions");
    let store = EntityStore::new();
    let gate = ActionGate::new();
    let release = gate.clone();
    store.on_action_error(move |id, _| release.release(id));
    let raw: EntityActionCallback = Rc::new(|_, _, _| Some(Uuid::new_v4()));
    let cb = gate.wrap(&raw);
    trace.record(
        "init",
        json!([]),
        json!({"active":false,"clean":gate.pending.borrow().is_empty()}),
    );
    for _ in 0..4 {
        for _ in 0..128 {
            let id = click(&cb).expect("retry");
            store.handle_notification(AppNotification::ActionError {
                action_id: id,
                error: "fixture".into(),
                error_details: None,
            });
        }
        let clean = gate.pending.borrow().is_empty();
        trace.record("batch", json!([]), json!({"active":true,"clean":clean}));
        assert!(clean);
    }
}
