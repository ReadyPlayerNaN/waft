//! Client-side admission for non-reentrant entity actions.
//!
//! The daemon remains the authoritative safety boundary, but UI-side admission
//! prevents rapid clicks from creating duplicate backend operations before the
//! first entity update arrives.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use uuid::Uuid;
use waft_protocol::Urn;

use crate::entity_store::EntityActionCallback;

#[derive(Clone, Default)]
pub struct ActionGate {
    pending: Rc<RefCell<HashMap<String, Uuid>>>,
}

impl ActionGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Wrap an action callback with semantic admission for transition actions.
    pub fn wrap(&self, callback: &EntityActionCallback) -> EntityActionCallback {
        let callback = callback.clone();
        let gate = self.clone();
        Rc::new(move |urn, action, params| {
            let Some(key) = action_key(&urn, &action) else {
                return callback(urn, action, params);
            };
            // Dispatch can re-enter this gate or clear it on disconnect. Hold
            // a unique reservation, never a RefCell borrow, across the call.
            let ticket = gate.try_reserve(&key)?;
            let action_id = callback(urn, action, params);
            let mut pending = gate.pending.borrow_mut();
            if pending.get(&key) == Some(&ticket) {
                if let Some(id) = action_id {
                    pending.insert(key, id);
                } else {
                    pending.remove(&key);
                }
            }
            action_id
        })
    }

    pub fn release(&self, action_id: Uuid) {
        self.pending.borrow_mut().retain(|_, id| *id != action_id);
    }

    pub fn clear(&self) {
        self.pending.borrow_mut().clear();
    }

    fn try_reserve(&self, key: &str) -> Option<Uuid> {
        let mut pending = self.pending.borrow_mut();
        if pending.contains_key(key) {
            return None;
        }
        let ticket = Uuid::new_v4();
        pending.insert(key.to_owned(), ticket);
        Some(ticket)
    }
}

fn action_key(urn: &Urn, action: &str) -> Option<String> {
    matches!(
        action,
        "connect"
            | "disconnect"
            | "activate"
            | "deactivate"
            | "toggle"
            | "toggle-connect"
            | "toggle-power"
            | "toggle-discoverable"
            | "pair-device"
            | "remove-device"
            | "set-enabled"
            | "set-profile"
            | "start"
            | "stop"
            | "restart"
            | "enable"
            | "disable"
    )
    .then(|| format!("{urn}:{action}"))
}

#[cfg(test)]
mod spock;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_actions_have_entity_scoped_keys() {
        let urn = Urn::new("networkmanager", "vpn", "office");
        assert_eq!(action_key(&urn, "connect"), Some(format!("{urn}:connect")));
        assert_eq!(action_key(&urn, "set-volume"), None);
    }

    #[test]
    fn release_clears_only_the_matching_action() {
        let gate = ActionGate::new();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        gate.pending.borrow_mut().insert("first".to_string(), first);
        gate.pending
            .borrow_mut()
            .insert("second".to_string(), second);
        gate.release(first);
        assert!(!gate.pending.borrow().values().any(|id| *id == first));
        assert!(gate.pending.borrow().values().any(|id| *id == second));
    }
}
