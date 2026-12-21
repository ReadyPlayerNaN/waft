//! waft-activity-viewer - standalone browser for the activity log.
//!
//! Reads `~/.local/state/waft/activity.db` directly (SQLite WAL allows
//! concurrent reads while the activity daemon writes). Shows one day at a
//! time: totals, per-app totals, and the raw interval timeline.
//!
//! Live updates: subscribes to the daemon's `activity-status` entity like
//! the settings app (shared `waft-client`); every plugin notification
//! triggers a debounced reload of the shown range, pausable from the
//! header. Without a daemon the viewer stays a plain DB browser.

mod db;
mod i18n;
mod window;

use std::sync::{Arc, Mutex};

use gtk::prelude::*;
use waft_client::{WaftClient, daemon_connection_task};
use waft_protocol::entity::activity::ACTIVITY_STATUS_ENTITY_TYPE;

fn main() -> glib::ExitCode {
    env_logger::init();

    // The connection task runs on this runtime for the whole process
    // lifetime (settings-app pattern); GTK loop never touches tokio.
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let app = rt.block_on(setup());
    app.run()
}

async fn setup() -> adw::Application {
    let app = adw::Application::builder()
        .application_id(waft_protocol::graphical_session::GraphicalSession::application_id(
            "com.waft.activity-viewer",
        ))
        .build();

    let (event_tx, event_rx) = flume::unbounded();
    let client_handle: Arc<Mutex<Option<WaftClient>>> = Arc::new(Mutex::new(None));
    // Subscribe + cached-status request are handled inside the task on
    // every (re)connect; it retries until the daemon appears.
    tokio::spawn(daemon_connection_task(
        event_tx,
        client_handle.clone(),
        &[ACTIVITY_STATUS_ENTITY_TYPE],
    ));

    app.connect_activate(move |app| {
        // Re-launching the same app id activates the running instance;
        // show the existing window instead of stacking a new one over it.
        if let Some(existing) = app.active_window() {
            existing.present();
            return;
        }
        let viewer = window::ActivityViewerWindow::new(app, event_rx.clone());
        viewer.window.present();
    });

    app
}
