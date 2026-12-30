//! Reconcile optimistic controls when an action is rejected or transport is lost.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use waft_client::{EntityActionCallback, EntityStore};

/// Wrap a section's dispatch callback without changing its entity subscriptions.
/// Success only releases ownership: the authoritative update can arrive later.
pub(super) fn reconciled_actions(
    store: &Rc<EntityStore>,
    dispatch: &EntityActionCallback,
    reconcile: Rc<dyn Fn()>,
) -> EntityActionCallback {
    let pending = Rc::new(RefCell::new(HashSet::new()));
    {
        let pending = pending.clone();
        let reconcile = reconcile.clone();
        store.on_action_error(move |id, _| {
            let owned = pending.borrow_mut().remove(&id);
            if owned {
                reconcile();
            }
        });
    }
    {
        let pending = pending.clone();
        store.on_action_success(move |id, _| {
            pending.borrow_mut().remove(&id);
        });
    }
    {
        let pending = pending.clone();
        let reconcile = reconcile.clone();
        store.on_disconnect(move || {
            let owned = !pending.borrow().is_empty();
            pending.borrow_mut().clear();
            if owned {
                reconcile();
            }
        });
    }
    let dispatch = dispatch.clone();
    Rc::new(move |urn, action, params| {
        let id = dispatch(urn, action, params);
        if let Some(id) = id {
            pending.borrow_mut().insert(id);
        } else {
            // Dispatch can be rejected inside a GTK notify handler. Updating
            // the same property there queues another notify until after its
            // reentrancy guard is cleared, causing a duplicate action. Defer
            // reconciliation until the originating signal emission has ended.
            let reconcile = reconcile.clone();
            gtk::glib::MainContext::ref_thread_default().spawn_local(async move {
                reconcile();
            });
        }
        id
    })
}

#[cfg(test)]
mod spock;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use uuid::Uuid;
    use waft_protocol::{AppNotification, Urn};

    fn cached_store() -> (Rc<EntityStore>, Urn) {
        let store = Rc::new(EntityStore::new());
        let urn = Urn::new("darkman", "dark-mode", "default");
        store.handle_notification(AppNotification::EntityUpdated {
            urn: urn.clone(),
            entity_type: None,
            data: serde_json::json!({"active": false}),
        });
        (store, urn)
    }

    fn reconciliation(store: &Rc<EntityStore>, urn: &Urn, active: &Rc<Cell<bool>>) -> Rc<dyn Fn()> {
        let store = store.clone();
        let urn = urn.clone();
        let active = active.clone();
        Rc::new(move || {
            let value = store
                .get_entity_typed::<serde_json::Value>(&urn)
                .expect("cached entity");
            active.set(value["active"].as_bool().expect("active"));
        })
    }

    #[test]
    fn failed_action_restores_unchanged_cached_state_and_ignores_unrelated_errors() {
        let (store, urn) = cached_store();
        let active = Rc::new(Cell::new(true));
        let id = Uuid::new_v4();
        let dispatch: EntityActionCallback = Rc::new(move |_, _, _| Some(id));
        let callback = reconciled_actions(&store, &dispatch, reconciliation(&store, &urn, &active));
        callback(urn, "toggle".into(), serde_json::Value::Null);
        let failure = |action_id| AppNotification::ActionError {
            action_id,
            error: "rejected".into(),
            error_details: None,
        };
        store.handle_notification(failure(Uuid::new_v4()));
        assert!(active.get());
        store.handle_notification(failure(id));
        assert!(!active.get());
        active.set(true);
        store.handle_notification(failure(id));
        assert!(active.get(), "completed actions no longer own the controls");
    }

    #[test]
    fn rejected_dispatch_and_disconnect_restore_cached_state() {
        let (store, urn) = cached_store();
        let active = Rc::new(Cell::new(true));
        let dispatch: EntityActionCallback = Rc::new(|_, _, _| None);
        let callback = reconciled_actions(&store, &dispatch, reconciliation(&store, &urn, &active));
        let context = gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                assert!(callback(urn.clone(), "toggle".into(), serde_json::Value::Null).is_none());
                assert!(
                    active.get(),
                    "rollback waits for the notify handler to return"
                );
                while context.pending() {
                    context.iteration(false);
                }
            })
            .expect("isolated test context");
        assert!(!active.get());
        let dispatch: EntityActionCallback = Rc::new(|_, _, _| Some(Uuid::new_v4()));
        let callback = reconciled_actions(&store, &dispatch, reconciliation(&store, &urn, &active));
        active.set(true);
        callback(urn, "toggle".into(), serde_json::Value::Null);
        store.handle_disconnect();
        assert!(!active.get());
    }

    #[test]
    fn success_waits_for_entity_update_instead_of_rolling_back() {
        let (store, urn) = cached_store();
        let active = Rc::new(Cell::new(true));
        let id = Uuid::new_v4();
        let dispatch: EntityActionCallback = Rc::new(move |_, _, _| Some(id));
        let callback = reconciled_actions(&store, &dispatch, reconciliation(&store, &urn, &active));
        callback(urn, "toggle".into(), serde_json::Value::Null);
        store.handle_notification(AppNotification::ActionSuccess {
            action_id: id,
            data: None,
        });
        assert!(active.get());
        store.handle_disconnect();
        assert!(active.get(), "success released pending ownership");
    }
}
