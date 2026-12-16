//! Plugin runner: eliminates boilerplate main() functions.
//!
//! Every plugin binary follows the same sequence: handle manifest CLI,
//! init logger, build tokio runtime, create plugin, create PluginRuntime,
//! optionally spawn background tasks, then run. This module provides
//! [`PluginRunner`] to express that in a few lines.

use std::future::Future;
use std::pin::Pin;

use anyhow::{Context, Result};

use waft_protocol::PluginDescription;
use waft_protocol::urn::Urn;

use crate::plugin::Entity;

use crate::manifest;
use crate::notifier::EntityNotifier;
use crate::plugin::Plugin;
use crate::runtime::PluginRuntime;

/// Builder for running a plugin with minimal boilerplate.
///
/// # Example
///
/// ```rust,no_run
/// # use anyhow::Result;
/// # use waft_plugin::runner::PluginRunner;
/// # struct MyPlugin;
/// # impl MyPlugin {
/// #     async fn new() -> Result<Self> { Ok(Self) }
/// # }
/// # #[async_trait::async_trait]
/// # impl waft_plugin::Plugin for MyPlugin {
/// #     fn get_entities(&self) -> Vec<waft_plugin::Entity> { vec![] }
/// #     async fn handle_action(&self, _: waft_plugin::Urn, _: String, _: serde_json::Value)
/// #         -> anyhow::Result<serde_json::Value> { Ok(serde_json::Value::Null) }
/// # }
/// fn main() -> Result<()> {
///     PluginRunner::new("my-plugin", &["my-entity"])
///         .run(|_notifier| async {
///             MyPlugin::new().await
///         })
/// }
/// ```
pub struct PluginRunner<'a> {
    name: &'a str,
    entity_types: &'a [&'a str],
    i18n: Option<(&'a waft_i18n::I18n, &'a str, &'a str)>,
    plain_meta: Option<(&'a str, &'a str)>,
    describe_fn: Option<fn() -> Option<PluginDescription>>,
    exclusive_actions: Vec<String>,
}

impl<'a> PluginRunner<'a> {
    /// Create a runner for a plugin with the given daemon name and entity types.
    pub fn new(name: &'a str, entity_types: &'a [&'a str]) -> Self {
        Self {
            name,
            entity_types,
            i18n: None,
            plain_meta: None,
            describe_fn: None,
            exclusive_actions: Vec::new(),
        }
    }

    /// Declare actions that must not run concurrently against the same
    /// entity. While one is in flight, the daemon rejects further requests
    /// for the same (entity, action) pair instead of queueing them.
    /// Undeclared actions are always admitted.
    pub fn exclusive(mut self, actions: &'a [&'a str]) -> Self {
        self.exclusive_actions = actions.iter().map(ToString::to_string).collect();
        self
    }

    /// Set i18n-based manifest metadata (most plugins use this).
    pub fn i18n(
        mut self,
        i18n: &'a waft_i18n::I18n,
        name_key: &'a str,
        description_key: &'a str,
    ) -> Self {
        self.i18n = Some((i18n, name_key, description_key));
        self
    }

    /// Set plain-string manifest metadata (no i18n).
    pub fn meta(mut self, name: &'a str, description: &'a str) -> Self {
        self.plain_meta = Some((name, description));
        self
    }

    /// Enable `provides --describe` support.
    ///
    /// The function is called during manifest generation (before the tokio
    /// runtime starts). Only needed for plugins that implement
    /// [`Plugin::describe()`] for self-documentation.
    pub fn describe(mut self, f: fn() -> Option<PluginDescription>) -> Self {
        self.describe_fn = Some(f);
        self
    }

    /// Handle manifest, init logger, build tokio runtime, and run the plugin.
    ///
    /// The `build` closure receives an [`EntityNotifier`] and must return the
    /// constructed plugin. Spawn any background tasks inside this closure
    /// before returning the plugin.
    pub fn run<P, F, Fut>(self, build: F) -> Result<()>
    where
        P: Plugin + 'static,
        F: FnOnce(EntityNotifier) -> Fut,
        Fut: Future<Output = Result<P>>,
    {
        // Resolve display name and description
        let (resolved_name, resolved_desc) = if let Some((i18n, name_key, desc_key)) = self.i18n {
            (i18n.t(name_key), i18n.t(desc_key))
        } else if let Some((name, description)) = self.plain_meta {
            (name.to_string(), description.to_string())
        } else {
            (String::new(), String::new())
        };

        // Initialize logging before handling the manifest CLI so serialization
        // failures are reported through the project logging framework.
        crate::init_plugin_logger("info");

        // Handle manifest CLI (provides / provides --describe)
        if manifest::handle_manifest(
            self.entity_types,
            &resolved_name,
            &resolved_desc,
            &self.exclusive_actions,
            self.describe_fn,
        ) {
            return Ok(());
        }

        log::info!("Starting {} plugin...", self.name);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("failed to create tokio runtime")?;
        let result = rt.block_on(async {
            let (notifier, notifier_rx) = EntityNotifier::new_pair();
            // Keep a clone of the notifier alive for the duration of the
            // runtime. Plugins that don't need background notifications
            // (e.g. caffeine, brightness) ignore the notifier in their build
            // closure, which drops the only Sender and causes the runtime's
            // notifier_rx.changed() to error out immediately. This keepalive
            // prevents that — same pattern as the claim_tx keepalive in
            // PluginRuntime::run().
            let _notifier_keepalive = notifier.clone();
            let plugin = build(notifier).await?;
            let runtime = PluginRuntime::from_parts(self.name, plugin, notifier_rx);
            runtime.run().await
        });
        // Detach the runtime instead of dropping it: Runtime::drop waits for
        // spawn_blocking tasks, and a stubborn one (a watcher parked on a
        // channel fed by its own watcher, a long-running on_click command)
        // would keep the whole plugin process alive forever after the daemon
        // connection is gone. Blocking tasks die with the process instead.
        rt.shutdown_background();
        result
    }
}

/// Helper to spawn a monitored background task that logs errors and exit.
///
/// Use this instead of bare `tokio::spawn` for plugin background tasks
/// (D-Bus signal monitors, event loops, etc.) to ensure failures are visible.
pub fn spawn_monitored<F>(label: &'static str, fut: F) -> tokio::task::JoinHandle<()>
where
    F: Future<Output = Result<()>> + Send + 'static,
{
    tokio::spawn(async move {
        if let Err(e) = fut.await {
            log::error!("[{label}] task failed: {e}");
        }
        log::debug!("[{label}] task stopped");
    })
}

/// One plugin hosted inside a bundled daemon process.
///
/// The hosted plugin keeps its full identity: daemon connection name, URN
/// prefix, manifest metadata, exclusive actions and runtime `describe()`.
#[derive(Clone)]
pub struct BundlePluginManifestEntry {
    pub name: String,
    pub entity_types: Vec<String>,
    pub description: String,
    pub exclusive_actions: Vec<String>,
}

/// Async constructor of a hosted plugin instance.
pub type BuildPlugin = Box<
    dyn FnOnce(EntityNotifier) -> Pin<Box<dyn Future<Output = Result<Box<dyn Plugin>>> + Send>>,
>;

/// Builder entry for a hosted plugin: manifest identity plus the async
/// constructor of the plugin instance.
pub struct BundlePluginEntry {
    pub manifest: BundlePluginManifestEntry,
    pub build: BuildPlugin,
}

/// Runner for a bundled daemon binary hosting several plugins.
///
/// One process, one tokio runtime — but one daemon connection per hosted
/// plugin, so the daemon sees the same plugin identities as with separate
/// processes (URN prefixes, manifests, per-plugin CanStop/crash tracking
/// all unchanged). The process lives as long as every hosted plugin does;
/// bundled plugins therefore answer `can_stop() == false` so the daemon
/// never disconnects an individual identity (there is no mechanism to
/// re-open a single connection inside the running bundle).
///
/// ```ignore
/// BundleRunner::new("misc", "Bundled waft plugins")
///     .push(clock::entry())
///     .push(caffeine::entry())
///     .run()?;
/// ```
pub struct BundleRunner {
    bundle_name: String,
    bundle_description: String,
    entries: Vec<BundlePluginEntry>,
}

impl BundleRunner {
    pub fn new(bundle_name: impl Into<String>, bundle_description: impl Into<String>) -> Self {
        Self {
            bundle_name: bundle_name.into(),
            bundle_description: bundle_description.into(),
            entries: Vec::new(),
        }
    }

    pub fn push(mut self, entry: BundlePluginEntry) -> Self {
        self.entries.push(entry);
        self
    }

    /// Handle the bundle manifest CLI, init logging, build one tokio
    /// runtime and run every hosted plugin connection concurrently.
    pub fn run(self) -> Result<()> {
        crate::init_plugin_logger("info");

        let manifests: Vec<manifest::BundledPluginManifest> = self
            .entries
            .iter()
            .map(|e| manifest::BundledPluginManifest {
                name: e.manifest.name.clone(),
                entity_types: e.manifest.entity_types.clone(),
                description: e.manifest.description.clone(),
                exclusive_actions: e.manifest.exclusive_actions.clone(),
            })
            .collect();
        if manifest::handle_bundle_manifest(&self.bundle_name, &self.bundle_description, &manifests)
        {
            return Ok(());
        }

        let names = self
            .entries
            .iter()
            .map(|e| e.manifest.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        log::info!("Starting bundled plugins: {names}");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("failed to create tokio runtime")?;
        let result: Result<()> = rt.block_on(async {
            let mut handles = Vec::new();
            // Per-entry keepalives held for the WHOLE block_on scope (same
            // pattern as the single-plugin runner): a hosted plugin that
            // ignores its notifier must not tear down its notifier_rx, which
            // would end that runtime's event loop before the initial entity
            // publication even leaves the write pump.
            let mut keepalives = Vec::new();
            for entry in self.entries {
                let (notifier, notifier_rx) = EntityNotifier::new_pair();
                keepalives.push(notifier.clone());
                let name = entry.manifest.name.clone();
                let plugin = (entry.build)(notifier).await?;
                let runtime = PluginRuntime::from_parts(
                    name,
                    BoxedPlugin(std::sync::Arc::new(plugin)),
                    notifier_rx,
                );
                handles.push(tokio::spawn(runtime.run()));
            }
            // Process lives until every hosted connection ends.
            for handle in handles {
                handle.await.context("bundled plugin runtime panicked")??;
            }
            drop(keepalives);
            Ok(())
        });
        rt.shutdown_background();
        result
    }
}

/// `PluginRuntime<P: Plugin>` needs a concrete `P`; hosted plugins are kept
/// as trait objects, so forward every trait method through the box.
struct BoxedPlugin(std::sync::Arc<Box<dyn Plugin>>);

#[async_trait::async_trait]
impl Plugin for BoxedPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        self.0.get_entities()
    }

    async fn handle_action(
        &self,
        urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        self.0.handle_action(urn, action, params).await
    }

    fn can_stop(&self) -> bool {
        self.0.can_stop()
    }

    fn describe(&self) -> Option<PluginDescription> {
        self.0.describe()
    }

    async fn handle_subscriber_count_changed(&self, entity_type: String, count: usize) {
        self.0.handle_subscriber_count_changed(entity_type, count).await;
    }

    async fn handle_action_cancelled(
        &self,
        urn: &Urn,
        action: &str,
        params: &serde_json::Value,
    ) {
        self.0.handle_action_cancelled(urn, action, params).await;
    }
}
