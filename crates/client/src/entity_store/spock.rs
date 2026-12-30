use super::*;
use serde_json::json;
use std::cell::Cell;

#[path = "../../../../spec/trace.rs"]
mod trace;

#[test]
fn many_listeners_request_one_remote_subscription() {
    let mut trace = trace::Trace::new("client_soak_subscribers");
    let store = EntityStore::new();
    let requests = Rc::new(Cell::new(0));
    let sent = requests.clone();
    store.set_subscription_requester(move |_| sent.set(sent.get() + 1));
    let calls = Rc::new(Cell::new(0));
    trace.record(
        "init",
        json!([]),
        json!({"active":false,"clean":store.subscribed_types().is_empty()}),
    );
    for i in 1..=4 {
        for _ in 0..32 {
            let n = calls.clone();
            store.subscribe_type("item", move || n.set(n.get() + 1));
        }
        calls.set(0);
        Listener::Entity.dispatch(&store, i);
        let clean = requests.get() == 1
            && calls.get() == 32 * usize::from(i)
            && store.subscribed_types() == ["item"];
        trace.record("batch", json!([]), json!({"active":true,"clean":clean}));
        assert!(clean);
    }
}

#[test]
fn reconnect_churn_releases_missing_snapshot_members() {
    let mut trace = trace::Trace::new("client_soak_cache");
    let store = EntityStore::new();
    let clean =
        || store.unconfirmed.borrow().is_empty() && store.get_entities_raw("item").is_empty();
    trace.record("init", json!([]), json!({"active":false,"clean":clean()}));
    for batch in 0..4 {
        for i in 0..128 {
            store.handle_notification(AppNotification::EntityUpdated {
                urn: Urn::new("fixture", "item", &format!("{batch}-{i}")),
                entity_type: None,
                data: json!(i),
            });
        }
        store.handle_disconnect();
        assert_eq!(store.get_entities_raw("item").len(), 128);
        store.handle_notification(AppNotification::StatusComplete {
            entity_type: "item".into(),
        });
        trace.record("batch", json!([]), json!({"active":true,"clean":clean()}));
        assert!(clean());
    }
}

#[derive(Clone, Copy)]
enum Listener {
    Entity,
    Success,
    Error,
    Details,
    Disconnect,
}

impl Listener {
    fn register(self, store: &EntityStore, cb: impl Fn() + 'static) {
        match self {
            Self::Entity => store.subscribe_type("item", cb),
            Self::Success => store.on_action_success(move |_, _| cb()),
            Self::Error => store.on_action_error(move |_, _| cb()),
            Self::Details => store.on_action_error_details(move |_, _| cb()),
            Self::Disconnect => store.on_disconnect(cb),
        }
    }

    fn dispatch(self, store: &EntityStore, version: u8) {
        let msg = match self {
            Self::Entity => AppNotification::EntityUpdated {
                urn: Urn::new("fixture", "item", "one"),
                entity_type: None,
                data: json!(version),
            },
            Self::Success => AppNotification::ActionSuccess {
                action_id: Uuid::from_u128(version.into()),
                data: None,
            },
            Self::Error | Self::Details => AppNotification::ActionError {
                action_id: Uuid::from_u128(version.into()),
                error: "fixture".into(),
                error_details: None,
            },
            Self::Disconnect => return store.handle_disconnect(),
        };
        store.handle_notification(msg);
    }
}

fn replay(name: &str, listener: Listener) {
    let store = Rc::new(EntityStore::new());
    let weak = Rc::downgrade(&store);
    let original = Rc::new(Cell::new(0));
    let added = Rc::new(Cell::new(0));
    let registered = Rc::new(Cell::new(false));
    let mut trace = trace::Trace::new(name);
    let snapshot =
        || json!({"original":original.get(), "added":added.get(), "registered":registered.get()});
    listener.register(&store, {
        let (original, added, registered) = (original.clone(), added.clone(), registered.clone());
        move || {
            original.set(original.get() + 1);
            if !registered.get() {
                let hits = added.clone();
                listener.register(&weak.upgrade().expect("live store"), move || {
                    hits.set(hits.get() + 1)
                });
                registered.set(true);
            }
        }
    });
    trace.record("init", json!([]), snapshot());
    for version in 1..=2 {
        // Preserve the last observation on panic, then fail the test normally.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            listener.dispatch(&store, version)
        }));
        trace.record("dispatch", json!([]), snapshot());
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
        assert_eq!((original.get(), added.get()), (version, version - 1));
    }
}

#[test]
fn entity_registration_during_update() {
    replay("callbacks_entity", Listener::Entity);
}
#[test]
fn registration_during_success() {
    replay("callbacks_success", Listener::Success);
}
#[test]
fn registration_during_error() {
    replay("callbacks_error", Listener::Error);
}
#[test]
fn registration_during_structured_error() {
    replay("callbacks_details", Listener::Details);
}
#[test]
fn registration_during_disconnect() {
    replay("callbacks_disconnect", Listener::Disconnect);
}
