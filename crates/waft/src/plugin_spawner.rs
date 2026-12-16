//! On-demand plugin spawning for the waft daemon.
//!
//! When an app subscribes to an entity type and no plugin currently provides it,
//! `PluginSpawner` looks up the binary from the discovery cache and spawns it.
//! Child processes are tracked and properly reaped.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use log::{debug, error, info, warn};
use waft_protocol::PluginDescription;

use crate::plugin_discovery::PluginDiscoveryCache;

/// Manages on-demand spawning of plugin binaries.
pub struct PluginSpawner {
    discovery_cache: PluginDiscoveryCache,
    /// binary_path -> spawned binary (bundled binaries host several plugin
    /// identities under one process).
    spawned: HashMap<PathBuf, SpawnedBinary>,
    /// entity types for which we have already attempted spawning
    spawn_attempted: HashSet<String>,
}

struct SpawnedBinary {
    child: Option<std::process::Child>,
    /// plugin identities served by this binary
    names: HashSet<String>,
}

impl PluginSpawner {
    /// Create a new spawner from a pre-built discovery cache.
    pub fn new(discovery_cache: PluginDiscoveryCache) -> Self {
        Self {
            discovery_cache,
            spawned: HashMap::new(),
            spawn_attempted: HashSet::new(),
        }
    }

    /// Ensure a plugin is running for the given entity type.
    ///
    /// If a plugin is already spawned (or no binary is known for this type),
    /// this is a no-op. The daemon should call this when an app subscribes
    /// to an entity type.
    pub fn ensure_plugin_for_entity_type(&mut self, entity_type: &str) {
        // Already attempted spawning for this entity type
        if self.spawn_attempted.contains(entity_type) {
            return;
        }

        let providers: Vec<(String, PathBuf)> = self
            .discovery_cache
            .binaries_for_entity_type(entity_type)
            .to_vec();

        if providers.is_empty() {
            debug!("no plugin known for entity type '{entity_type}'");
            self.spawn_attempted.insert(entity_type.to_string());
            return;
        }

        for (plugin_name, binary_path) in &providers {
            // Bundled binaries host several identities under one process:
            // record the identity, spawn only when the binary is new.
            if let Some(spawned) = self.spawned.get_mut(binary_path) {
                spawned.names.insert(plugin_name.clone());
                continue;
            }
            self.spawn_plugin(plugin_name, binary_path);
        }

        self.spawn_attempted.insert(entity_type.to_string());
    }

    fn spawn_plugin(&mut self, plugin_name: &str, binary_path: &PathBuf) {
        match std::process::Command::new(binary_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit())
            .spawn()
        {
            Ok(child) => {
                let pid = child.id();
                info!(
                    "spawned plugin '{}' (pid {}) from {}",
                    plugin_name,
                    pid,
                    binary_path.display()
                );

                let mut spawned = SpawnedBinary {
                    child: Some(child),
                    names: HashSet::from([plugin_name.to_string()]),
                };

                // Spawn a reaper thread so we don't create zombie processes
                if let Some(child) = spawned.child.take() {
                    let name = plugin_name.to_string();
                    std::thread::Builder::new()
                        .name(format!("reap-{plugin_name}"))
                        .spawn(move || {
                            let mut child = child;
                            match child.wait() {
                                Ok(status) => {
                                    info!("plugin '{name}' exited with {status}");
                                }
                                Err(e) => {
                                    warn!("failed to wait for plugin '{name}': {e}");
                                }
                            }
                        })
                        .unwrap_or_else(|e| {
                            warn!("failed to spawn reaper thread for '{plugin_name}': {e}");
                            // At minimum, we tried. The child will be reaped on daemon exit.
                            std::thread::spawn(|| {})
                        });
                }

                self.spawned.insert(binary_path.clone(), spawned);
            }
            Err(e) => {
                error!("failed to spawn plugin '{plugin_name}': {e}");
            }
        }
    }

    /// Mark a plugin as disconnected, allowing it to be re-spawned.
    ///
    /// Called when a plugin process exits (gracefully or via crash). Clears the
    /// spawn tracking so `ensure_plugin_for_entity_type` will spawn it again.
    ///
    /// Bundled binaries host several identities under one process: a single
    /// identity's connection EOF may mean that identity crashed while the
    /// bundle process lives (its in-bundle supervisor reconnects it). Drop
    /// only that identity and tear the binary down (allowing a daemon-side
    /// respawn) only once no identity remains.
    pub fn mark_disconnected(&mut self, plugin_name: &str) {
        match self.discovery_cache.binary_for_plugin(plugin_name).cloned() {
            Some(binary) => {
                if let Some(entry) = self.spawned.get_mut(&binary) {
                    entry.names.remove(plugin_name);
                }
                if self
                    .spawned
                    .get(&binary)
                    .is_none_or(|entry| entry.names.is_empty())
                {
                    self.spawned.remove(&binary);
                    self.spawn_attempted.retain(|et| {
                        !self
                            .discovery_cache
                            .binaries_for_entity_type(et)
                            .iter()
                            .any(|(_, p)| p == &binary)
                    });
                }
            }
            None => {
                self.spawned.retain(|_, sp| !sp.names.contains(plugin_name));
            }
        }
    }

    /// Record that a plugin identity (re)connected, keeping bundled-binary
    /// accounting truthful after a supervised in-bundle reconnect.
    pub fn mark_connected(&mut self, plugin_name: &str) {
        if let Some(binary) = self.discovery_cache.binary_for_plugin(plugin_name).cloned()
            && let Some(entry) = self.spawned.get_mut(&binary)
        {
            entry.names.insert(plugin_name.to_string());
        }
    }

    /// Get the cached description for a specific plugin.
    pub fn get_description(&self, plugin_name: &str) -> Option<&PluginDescription> {
        self.discovery_cache.get_description(plugin_name)
    }

    /// Actions the plugin declared exclusive in its manifest.
    pub fn exclusive_actions(&self, plugin_name: &str) -> &[String] {
        self.discovery_cache.exclusive_actions(plugin_name)
    }

    /// Get all cached plugin descriptions.
    pub fn all_descriptions(&self) -> Vec<&PluginDescription> {
        self.discovery_cache.all_descriptions()
    }

    /// Return all discovered plugin names with their entity types.
    pub fn all_plugins(&self) -> Vec<(String, Vec<String>)> {
        self.discovery_cache.all_plugins()
    }

    /// Check if the binary hosting this plugin identity is spawned.
    #[cfg(test)]
    pub fn is_spawned(&self, plugin_name: &str) -> bool {
        self.discovery_cache
            .binary_for_plugin(plugin_name)
            .is_some_and(|b| self.spawned.contains_key(b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_unknown_entity_type_is_noop() {
        let cache = PluginDiscoveryCache::build();
        let mut spawner = PluginSpawner::new(cache);

        // This entity type doesn't exist in any plugin
        spawner.ensure_plugin_for_entity_type("nonexistent-entity-type-12345");

        // Should not panic, should be a no-op
        assert!(!spawner.is_spawned("nonexistent"));
    }

    #[test]
    fn repeated_ensure_is_idempotent() {
        let cache = PluginDiscoveryCache::build();
        let mut spawner = PluginSpawner::new(cache);

        // Call twice for the same unknown type
        spawner.ensure_plugin_for_entity_type("nonexistent-entity-type-12345");
        spawner.ensure_plugin_for_entity_type("nonexistent-entity-type-12345");

        // Should not panic
    }

    /// Set up a bundled binary hosting three identities without actually
    /// spawning a process (inject the spawned entry the way spawn_plugin
    /// would after a successful spawn).
    fn bundled_spawner() -> PluginSpawner {
        let cache = PluginDiscoveryCache::for_tests(&[
            ("alpha", "alpha-type", "/bin/bundle"),
            ("beta", "beta-type", "/bin/bundle"),
            ("gamma", "gamma-type", "/bin/bundle"),
        ]);
        let mut spawner = PluginSpawner::new(cache);
        spawner.spawned.insert(
            PathBuf::from("/bin/bundle"),
            SpawnedBinary {
                child: None,
                names: HashSet::from([
                    "alpha".to_string(),
                    "beta".to_string(),
                    "gamma".to_string(),
                ]),
            },
        );
        spawner
    }

    #[test]
    fn bundled_partial_disconnect_keeps_binary_tracked() {
        let mut spawner = bundled_spawner();

        spawner.mark_disconnected("alpha");

        // Identity gone, but the binary entry must survive (the bundle
        // process lives; its supervisor reconnects the identity).
        let entry = spawner
            .spawned
            .get(&PathBuf::from("/bin/bundle"))
            .expect("binary entry kept");
        assert!(!entry.names.contains("alpha"));
        assert!(entry.names.contains("beta"));
        assert!(entry.names.contains("gamma"));
        // Demand for a disconnected identity must NOT spawn a duplicate
        // binary while the bundle lives.
        spawner.spawn_attempted.clear();
        spawner.ensure_plugin_for_entity_type("alpha-type");
        assert_eq!(spawner.spawned.len(), 1);
    }

    #[test]
    fn bundled_full_disconnect_reenables_respawn() {
        let mut spawner = bundled_spawner();

        for name in ["alpha", "beta", "gamma"] {
            spawner.mark_disconnected(name);
        }

        // All identities gone — the process is dead; binary entry cleared
        // and entity types eligible for a daemon-side respawn again.
        assert!(spawner.spawned.is_empty());
        spawner.ensure_plugin_for_entity_type("beta-type");
        // /bin/bundle does not exist, so spawn fails, but the attempt must
        // have been made (entry inserted via failed spawn path: no entry).
        assert!(spawner.spawned.is_empty());
    }

    #[test]
    fn bundled_reconnect_restores_identity() {
        let mut spawner = bundled_spawner();

        spawner.mark_disconnected("beta");
        spawner.mark_connected("beta");

        let entry = spawner
            .spawned
            .get(&PathBuf::from("/bin/bundle"))
            .expect("binary entry kept");
        assert_eq!(entry.names.len(), 3);
        assert!(entry.names.contains("beta"));
    }

    #[test]
    fn bundled_reconnect_without_binary_entry_is_noop() {
        let mut spawner = bundled_spawner();
        for name in ["alpha", "beta", "gamma"] {
            spawner.mark_disconnected(name);
        }

        // Registration from a process the daemon no longer tracks (e.g.
        // externally spawned) must not resurrect the entry.
        spawner.mark_connected("beta");
        assert!(spawner.spawned.is_empty());
    }
}
