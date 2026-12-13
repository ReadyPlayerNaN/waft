//! waft-activity-viewer - standalone browser for the activity log.
//!
//! Reads `~/.local/state/waft/activity.db` directly (SQLite WAL allows
//! concurrent reads while the activity daemon writes). Shows one day at a
//! time: totals, per-app totals, and the raw interval timeline.

mod db;
mod i18n;
mod window;

use gtk::prelude::*;

fn main() -> glib::ExitCode {
    env_logger::init();

    let app = adw::Application::builder()
        .application_id("com.waft.activity-viewer")
        .build();

    app.connect_activate(|app| {
        let viewer = window::ActivityViewerWindow::new(app);
        viewer.window.present();
    });

    app.run()
}
