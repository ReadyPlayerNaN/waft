//! Plugin SDK for building waft plugins (entity-based architecture).
//!
//! This crate provides the infrastructure for building plugin processes that
//! connect to the waft daemon via Unix socket and provide domain entities.
//!
//! # Architecture
//!
//! Plugins are socket **clients** that connect to the waft daemon at
//! `$XDG_RUNTIME_DIR/waft/daemon.sock`. They send `EntityUpdated`/`EntityRemoved`
//! messages and receive `TriggerAction`/`CanStop` commands.
//!
//! # Example
//!
//! ```rust,no_run
//! use waft_plugin::*;
//! use waft_protocol::urn::Urn;
//!
//! struct MyPlugin;
//!
//! #[async_trait::async_trait]
//! impl Plugin for MyPlugin {
//!     fn get_entities(&self) -> Vec<Entity> {
//!         vec![Entity::new(
//!             Urn::new("my-plugin", "my-entity", "default"),
//!             "my-entity",
//!             &serde_json::json!({"value": 42}),
//!         )]
//!     }
//!
//!     async fn handle_action(
//!         &self,
//!         _urn: Urn,
//!         _action: String,
//!         _params: serde_json::Value,
//!     ) -> anyhow::Result<serde_json::Value> {
//!         Ok(serde_json::Value::Null)
//!     }
//! }
//! ```

pub mod action_error;
pub mod config;
pub mod dbus_monitor;
pub mod dbus_proxy;
pub mod manifest;
pub mod notifier;
pub mod plugin;
pub mod poison_recovery;
pub mod runner;
pub mod runtime;
pub mod state_locker;
pub mod transport;

/// Current UNIX time in whole seconds (0 if the clock is before the
/// epoch, which never happens in practice but keeps the math total).
/// Shared by plugins that stamp entity/status timestamps.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub use action_error::PluginActionError;
pub use notifier::EntityNotifier;
pub use plugin::{Entity, Plugin};
pub use poison_recovery::lock_or_recover;
pub use runner::{BundlePluginEntry, BundlePluginManifestEntry, BundleRunner, PluginRunner, spawn_monitored};
pub use manifest::BundledPluginManifest;
pub use runtime::{PluginRuntime, daemon_socket_path};
pub use state_locker::StateLocker;

// Re-export serde_json for plugin action params
pub use serde_json;

// Re-export protocol types commonly used by plugins
pub use waft_protocol::PluginDescription;
pub use waft_protocol::description;
pub use waft_protocol::entity;
pub use waft_protocol::urn::Urn;
pub use waft_protocol::{PluginCommand, PluginMessage};

/// Initialize env_logger for plugin processes.
///
/// The log level defaults to the provided `default_level`, but can be
/// overridden via the `RUST_LOG` environment variable.
pub fn init_plugin_logger(default_level: &str) {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_level))
        .init();
}
