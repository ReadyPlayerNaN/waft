//! Plugin trait and Entity type.
//!
//! Plugins implement the `Plugin` trait to provide domain entities and
//! handle actions. Unlike the old `PluginDaemon` trait that returned
//! widget descriptions, `Plugin` returns domain data as entities.

use serde::Serialize;
use waft_protocol::PluginDescription;
use waft_protocol::urn::Urn;

/// A domain entity produced by a plugin.
///
/// Each entity has a URN (unique identifier), an entity type string,
/// and a JSON-serialized data payload.
#[derive(Debug, Clone)]
pub struct Entity {
    /// Unique identifier: `{plugin}/{entity-type}/{id}`.
    pub urn: Urn,
    /// Entity type string (e.g. "clock", "dark-mode").
    pub entity_type: String,
    /// Serialized entity data.
    pub data: serde_json::Value,
}

impl Entity {
    /// Create an entity with typed data.
    ///
    /// Serializes `data` to a `serde_json::Value`.
    ///
    /// # Panics
    ///
    /// Panics if `data` cannot be serialized to JSON (should not happen
    /// for well-formed domain structs).
    pub fn new<T: Serialize>(urn: Urn, entity_type: &str, data: &T) -> Self {
        Self {
            urn,
            entity_type: entity_type.to_string(),
            data: serde_json::to_value(data).expect("entity data must be JSON-serializable"),
        }
    }
}

/// Trait for waft plugins.
///
/// Plugins are `Send + Sync` because the runtime may call `get_entities()`
/// from a different context than `handle_action()`. Use interior mutability
/// (e.g. `Arc<StdMutex<State>>`) for shared mutable state.
#[async_trait::async_trait]
pub trait Plugin: Send + Sync {
    /// Return all current entities.
    ///
    /// Called when connecting to the daemon and whenever the `EntityNotifier`
    /// fires. The runtime diffs against previous state and sends
    /// `EntityUpdated`/`EntityRemoved` messages to the daemon.
    fn get_entities(&self) -> Vec<Entity>;

    /// Handle an action triggered by an app via the daemon.
    ///
    /// Returns `Ok(Value::Null)` for actions with no response data, or
    /// `Ok(value)` to send response data back to the requesting app.
    ///
    /// # Arguments
    ///
    /// * `urn` - The entity the action targets
    /// * `action` - Action name (e.g. "toggle", "click")
    /// * `params` - Action parameters as JSON
    async fn handle_action(
        &self,
        urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value>;

    /// Whether the plugin can stop gracefully.
    ///
    /// Called when the daemon sends a `CanStop` command. Returns `true`
    /// by default. Override to return `false` if the plugin needs to
    /// finish work before stopping.
    fn can_stop(&self) -> bool {
        true
    }

    /// Describe this plugin's entity types, properties, and actions.
    ///
    /// Called during manifest generation (`provides --describe`), not at
    /// runtime. Returns `None` by default (plugin has no description).
    /// Override to provide self-documentation for settings UIs and CLI tools.
    fn describe(&self) -> Option<PluginDescription> {
        None
    }

    /// Called by the runtime when the daemon's subscriber count for an entity type changes.
    ///
    /// Plugins can use this to lazily start or stop expensive monitoring work.
    /// Calls are serialized across entity types. Bursts may be coalesced to the
    /// latest count, so reconcile absolute demand rather than counting edges.
    /// Default: no-op.
    async fn handle_subscriber_count_changed(&self, _entity_type: String, _count: usize) {}

    /// Called before the runtime aborts an action that exceeded its lifecycle
    /// deadline or was explicitly cancelled by the daemon. Plugins should
    /// clear intermediate state and emit a fresh authoritative snapshot.
    async fn handle_action_cancelled(
        &self,
        _urn: &Urn,
        _action: &str,
        _params: &serde_json::Value,
    ) {
    }
}

#[async_trait::async_trait]
impl Plugin for Box<dyn Plugin> {
    fn get_entities(&self) -> Vec<Entity> {
        (**self).get_entities()
    }

    async fn handle_action(
        &self,
        urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        (**self).handle_action(urn, action, params).await
    }

    fn can_stop(&self) -> bool {
        (**self).can_stop()
    }

    fn describe(&self) -> Option<PluginDescription> {
        (**self).describe()
    }

    async fn handle_subscriber_count_changed(&self, entity_type: String, count: usize) {
        (**self).handle_subscriber_count_changed(entity_type, count).await;
    }

    async fn handle_action_cancelled(&self, urn: &Urn, action: &str, params: &serde_json::Value) {
        (**self).handle_action_cancelled(urn, action, params).await;
    }
}
