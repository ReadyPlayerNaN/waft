//! On-demand plugin spawning for the waft daemon.
//!
//! When an app subscribes to an entity type and no plugin currently provides it,
//! `PluginSpawner` looks up the binary from the discovery cache and spawns it.
//! Child processes are tracked and properly reaped. Built-in plugins hosted
//! in-process by the daemon (see `crate::plugin_host`) are described here so
//! manifests, descriptions and exclusive actions behave identically, but they
//! are started by the daemon itself, never spawned as processes.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use log::{debug, error, info, warn};
use waft_protocol::PluginDescription;

use crate::plugin_discovery::PluginDiscoveryCache;

/// Static description of one built-in plugin hosted in-process.
#[derive(Debug, Clone)]
pub struct HostedSpec {
    pub name: String,
    pub entity_types: Vec<String>,
    pub description: String,
    pub exclusive_actions: Vec<String>,
}

/// A spawned plugin binary process.
struct SpawnedBinary {
    child: Option<std::process::Child>,
}

/// Manages on-demand spawning of plugin binaries.
pub struct PluginSpawner {
    discovery_cache: PluginDiscoveryCache,
    pub(crate) session:Option<(waft_protocol::graphical_session::GraphicalSession,PathBuf)>,
    /// binary_path -> spawned binary (one process serves one plugin identity).
    spawned: HashMap<PathBuf, SpawnedBinary>,
    /// entity types for which we have already attempted spawning
    spawn_attempted: HashSet<String>,
    /// Built-in plugins hosted in-process by the daemon.
    hosted: Vec<HostedSpec>,
}

impl PluginSpawner {
    /// Create a new spawner from a pre-built discovery cache and the static
    /// list of built-in plugins hosted in-process.
    pub fn new(discovery_cache: PluginDiscoveryCache, hosted: Vec<HostedSpec>) -> Self {
        Self {
            discovery_cache,
            session:None,
            spawned: HashMap::new(),
            spawn_attempted: HashSet::new(),
            hosted,
        }
    }

    /// Ensure a plugin is running for the given entity type.
    ///
    /// If a plugin is already spawned (or no binary is known for this type),
    /// this is a no-op. The daemon should call this when an app subscribes
    /// to an entity type. In-process hosted plugins are started by the
    /// daemon directly and never appear here.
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

        for (plugin_name, binary_path) in providers {
            if self.spawned.contains_key(&binary_path) {
                continue;
            }
            self.spawn_plugin(&plugin_name, &binary_path);
        }

        self.spawn_attempted.insert(entity_type.to_string());
    }

    fn spawn_plugin(&mut self, plugin_name: &str, binary_path: &PathBuf) {
        let mut command=std::process::Command::new(binary_path);
        if let Some((session,path))=&self.session {session.configure(&mut command);command.env("WAFT_DAEMON_SOCKET",path);}
        match command.stdin(std::process::Stdio::null())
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
    /// Called when a plugin process exits (gracefully or via crash). Clears
    /// the spawn tracking so `ensure_plugin_for_entity_type` will spawn it
    /// again. In-process hosted identities have no spawn bookkeeping; the
    /// daemon restarts them through its own backoff scheduler.
    pub fn mark_disconnected(&mut self, plugin_name: &str) {
        let Some(binary) = self.discovery_cache.binary_for_plugin(plugin_name).cloned() else {
            return;
        };
        if self.spawned.remove(&binary).is_some() {
            self.spawn_attempted.retain(|et| {
                !self
                    .discovery_cache
                    .binaries_for_entity_type(et)
                    .iter()
                    .any(|(_, p)| p == &binary)
            });
        }
    }

    /// Restart just the disconnected provider, even if it never published.
    pub(crate) fn restart_disconnected(&mut self, plugin_name: &str) {
        if let Some(binary) = self.discovery_cache.binary_for_plugin(plugin_name).cloned()
            && !self.spawned.contains_key(&binary)
        {
            self.spawn_plugin(plugin_name, &binary);
        }
    }

    /// Description of a plugin: built-in hosted specs take precedence over
    /// discovery (they describe the in-process identity).
    pub fn get_description(&self, plugin_name: &str) -> Option<PluginDescription> {
        if let Some(spec) = self.hosted.iter().find(|s| s.name == plugin_name) {
            return Some(hosted_description(spec));
        }
        self.discovery_cache
            .get_description(plugin_name)
            .cloned()
    }

    /// Actions the plugin declared exclusive in its manifest.
    pub fn exclusive_actions(&self, plugin_name: &str) -> Vec<String> {
        if let Some(spec) = self.hosted.iter().find(|s| s.name == plugin_name) {
            return spec.exclusive_actions.clone();
        }
        self.discovery_cache
            .exclusive_actions(plugin_name)
            .to_vec()
    }

    /// Get all cached plugin descriptions (discovered binaries plus built-in
    /// hosted plugins).
    pub fn all_descriptions(&self) -> Vec<PluginDescription> {
        let mut all: Vec<PluginDescription> = self
            .discovery_cache
            .all_descriptions()
            .into_iter()
            .cloned()
            .collect();
        all.extend(self.hosted.iter().map(hosted_description));
        all
    }

    /// Return all discovered plugin names with their entity types, including
    /// built-in hosted plugins.
    pub fn all_plugins(&self) -> Vec<(String, Vec<String>)> {
        let mut all = self.discovery_cache.all_plugins();
        for spec in &self.hosted {
            if !all.iter().any(|(name, _)| name == &spec.name) {
                all.push((spec.name.clone(), spec.entity_types.clone()));
            }
        }
        all
    }

    /// Check if the binary hosting this plugin identity is spawned.
    #[cfg(test)]
    pub fn is_spawned(&self, plugin_name: &str) -> bool {
        self.discovery_cache
            .binary_for_plugin(plugin_name)
            .is_some_and(|b| self.spawned.contains_key(b))
    }
}

/// Build a minimal [`PluginDescription`] from a hosted spec. Per-entity-type
/// schema detail lives in the static protocol registry; the hosted spec only
/// carries the plugin-level summary.
fn hosted_description(spec: &HostedSpec) -> PluginDescription {
    PluginDescription {
        name: spec.name.clone(),
        display_name: crate::plugin_discovery::title_case(&spec.name),
        description: spec.description.clone(),
        entity_types: spec
            .entity_types
            .iter()
            .map(|et| waft_protocol::description::EntityTypeDescription {
                entity_type: et.clone(),
                display_name: crate::plugin_discovery::title_case(et),
                description: String::new(),
                properties: Vec::new(),
                actions: Vec::new(),
                data_schema: None,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_unknown_entity_type_is_noop() {
        let cache = PluginDiscoveryCache::build();
        let mut spawner = PluginSpawner::new(cache, Vec::new());

        // This entity type doesn't exist in any plugin
        spawner.ensure_plugin_for_entity_type("nonexistent-entity-type-12345");

        // Should not panic, should be a no-op
        assert!(!spawner.is_spawned("nonexistent"));
    }

    #[test]
    fn repeated_ensure_is_idempotent() {
        let cache = PluginDiscoveryCache::build();
        let mut spawner = PluginSpawner::new(cache, Vec::new());

        // Call twice for the same unknown type
        spawner.ensure_plugin_for_entity_type("nonexistent-entity-type-12345");
        spawner.ensure_plugin_for_entity_type("nonexistent-entity-type-12345");

        // Should not panic
    }

    fn spawner_with_hosted() -> PluginSpawner {
        let cache = PluginDiscoveryCache::build();
        PluginSpawner::new(
            cache,
            vec![HostedSpec {
                name: "clock".to_string(),
                entity_types: vec!["clock".to_string()],
                description: "Clock".to_string(),
                exclusive_actions: vec![],
            }],
        )
    }

    #[test]
    fn hosted_specs_appear_in_all_plugins() {
        let spawner = spawner_with_hosted();
        let names: Vec<String> = spawner.all_plugins().into_iter().map(|(n, _)| n).collect();
        assert!(names.contains(&"clock".to_string()));
    }

    #[test]
    fn hosted_exclusive_actions_take_precedence() {
        let cache = PluginDiscoveryCache::build();
        let mut spawner = PluginSpawner::new(
            cache,
            vec![HostedSpec {
                name: "caffeine".to_string(),
                entity_types: vec!["sleep-inhibitor".to_string()],
                description: "Caffeine".to_string(),
                exclusive_actions: vec!["toggle".to_string()],
            }],
        );
        assert_eq!(spawner.exclusive_actions("caffeine"), vec!["toggle".to_string()]);
        // Overwrite with an empty-spec lookup still returns empty, not stale data.
        spawner = spawner_with_hosted();
        assert!(spawner.exclusive_actions("nonexistent").is_empty());
    }

    #[test]
    fn hosted_descriptions_are_served() {
        let spawner = spawner_with_hosted();
        let desc = spawner.get_description("clock").expect("hosted description");
        assert_eq!(desc.name, "clock");
        assert_eq!(desc.entity_types.len(), 1);
        assert_eq!(desc.entity_types[0].entity_type, "clock");

        let all = spawner.all_descriptions();
        assert!(all.iter().any(|d| d.name == "clock"));
    }
}
