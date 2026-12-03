//! Thin entrypoint; all logic lives in the library crate.

fn main() -> anyhow::Result<()> {
    waft_plugin_networkmanager::plugin::run()
}
