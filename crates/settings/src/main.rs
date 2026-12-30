//! waft-settings - Standalone settings application for Waft.

mod app;
mod atomic_file;
mod audio;
mod bluetooth;
mod display;
mod entity_list_group;
mod i18n;
mod kdl_config;
mod kdl_niri_windows;
mod keyboard;
mod keyboard_shortcuts;
mod keyed_widget_list;
mod niri_windows;
mod notifications;
mod online_accounts;
mod page_layout;
mod pages;
mod plugins;
mod prefs;
mod projects;
mod resources;
mod scheduler;
mod search_index;
mod search_results;
mod services;
mod sidebar;
mod sounds;
mod startup;
mod subscription;
mod vpn;
mod wallpaper;
mod weather;
mod wifi;
mod window;
mod wired;

#[cfg(test)]
#[path = "../../../spec/trace.rs"]
mod trace;

use clap::Parser;
use gtk::prelude::*;

#[derive(Parser)]
#[command(name = "waft-settings")]
struct Cli {
    /// Navigate to a specific settings page on startup.
    #[arg(long)]
    page: Option<String>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    env_logger::init();

    let rt = tokio::runtime::Runtime::new()?;
    let gtk_app = rt.block_on(app::setup(cli.page))?;

    // Pass the real process arguments so GTK forwards them to the primary instance
    // via D-Bus when the app is already running.  The primary instance's
    // connect_command_line handler reads --page from these forwarded args.
    let exit_code = gtk_app.run();
    std::process::exit(exit_code.into());
}
