//! Built-in plugins linked into the waft daemon process:
//! `clock`, `caffeine`, `internal-apps` and `xdg-apps`.
//!
//! The daemon hosts these plugins in-process: each runs as a supervised
//! task inside the daemon with its own virtual daemon connection, so every
//! plugin keeps its identity (name, URN prefix, manifest, exclusive
//! actions) while a plugin panic can never take the daemon down — the
//! daemon's host supervisor rebuilds and reconnects the identity instead.
//!
//! Hosted plugins answer `can_stop() == false`: the daemon never stops an
//! individual identity, it only rebuilds it after a failure.

pub mod caffeine;
pub mod clock;
pub mod internal_apps;
pub mod xdg_apps;
pub mod xdg;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use waft_plugin::{EntityNotifier, Plugin};

/// Async constructor of a built-in plugin instance. `Fn` (not `FnOnce`):
/// the daemon's host supervisor re-invokes it to rebuild the plugin after
/// its runtime dies.
pub type BuiltinBuild = Arc<
    dyn Fn(EntityNotifier) -> Pin<Box<dyn Future<Output = anyhow::Result<Box<dyn Plugin>>> + Send>> + Send + Sync,
>;

/// Definition of one built-in plugin hosted in-process by the daemon.
#[derive(Clone)]
pub struct BuiltinEntry {
    pub name: String,
    pub entity_types: Vec<String>,
    pub description: String,
    pub exclusive_actions: Vec<String>,
    pub build: BuiltinBuild,
}

/// Every built-in plugin the daemon hosts in-process.
pub fn entries() -> Vec<BuiltinEntry> {
    vec![
        clock::entry(),
        caffeine::entry(),
        internal_apps::entry(),
        xdg_apps::entry(),
    ]
}
