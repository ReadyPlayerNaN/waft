//! Bundled daemon hosting the small stateless-watcher plugins:
//! `clock`, `caffeine`, `internal-apps` and `xdg-apps`.
//!
//! One process, one tokio runtime — but one daemon connection per hosted
//! plugin, so every plugin keeps its identity (name, URN prefix, manifest,
//! CanStop semantics). See `waft_plugin::runner::BundleRunner`.
//!
//! Hosted plugins answer `can_stop() == false`: the daemon must not
//! disconnect an individual identity because there is no mechanism to
//! re-open a single connection inside the running bundle. The process
//! exits only when the whole bundle stops.

pub mod caffeine;
pub mod clock;
pub mod internal_apps;
pub mod xdg_apps;
pub mod xdg;

/// Run the bundle: manifest CLI, one runtime, four daemon connections.
pub fn run() -> anyhow::Result<()> {
    waft_plugin::runner::BundleRunner::new(
        "basics",
        "Bundled waft plugins (clock, caffeine, internal-apps, xdg-apps)",
    )
    .push(clock::entry())
    .push(caffeine::entry())
    .push(internal_apps::entry())
    .push(xdg_apps::entry())
    .run()
}
