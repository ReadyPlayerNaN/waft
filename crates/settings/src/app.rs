//! Application setup and initialization.
//!
//! Creates channels, spawns daemon connection, sets up action writer thread,
//! and wires up the GTK application with EntityStore and SettingsWindow.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gtk::prelude::*;
use waft_client::{
    ActionGate, ClientEvent, EntityActionCallback, EntityStore, WaftClient, daemon_connection_task,
};

use crate::window::SettingsWindow;

pub async fn setup(
    initial_page: Option<String>,
) -> Result<adw::Application, Box<dyn std::error::Error>> {
    crate::resources::register();

    // 1. Create channels
    let (event_tx, event_rx) = flume::unbounded::<ClientEvent>();
    let (action_tx, action_rx) =
        std::sync::mpsc::channel::<(uuid::Uuid, waft_protocol::Urn, String, serde_json::Value)>();

    // 2. Create client handle for write path
    let client_handle: Arc<Mutex<Option<WaftClient>>> = Arc::new(Mutex::new(None));

    // 3. Capture tokio handle for use from connect_startup (a sync glib callback).
    let rt_handle = tokio::runtime::Handle::current();

    // 4. Create entity action callback (routes UI actions to the writer thread).
    let client_for_dispatch = client_handle.clone();
    let raw_entity_action_callback: EntityActionCallback =
        Rc::new(move |urn, action_name, params| {
            if !client_for_dispatch
                .try_lock()
                .is_ok_and(|client| client.is_some())
            {
                return None;
            }
            let action_id = uuid::Uuid::new_v4();
            if let Err(e) = action_tx.send((action_id, urn, action_name, params)) {
                log::warn!("[settings] failed to send action: {e}");
                return None;
            }
            Some(action_id)
        });
    let action_gate = ActionGate::new();
    let entity_action_callback = action_gate.wrap(&raw_entity_action_callback);

    // Wrap one-shot values in slots so they can be taken inside connect_startup.
    // connect_startup requires Fn (not FnOnce) but fires exactly once, in the
    // primary instance only.  Secondary instances (HANDLES_COMMAND_LINE) exit
    // before startup fires, so these daemon-facing resources are never created
    // for them.
    let event_tx_slot = RefCell::new(Some(event_tx));
    let action_rx_slot = RefCell::new(Some(action_rx));

    // 6. Create GTK application
    let app = adw::Application::builder()
        .application_id(waft_protocol::graphical_session::GraphicalSession::application_id("com.waft.settings"))
        .build();

    // Enable command-line handling so that a second invocation (when the app is
    // already running) forwards its arguments to the primary instance via D-Bus
    // instead of becoming a new process.  The primary instance's
    // connect_command_line handler then reads --page and activates the
    // navigate-to action that is registered by SettingsWindow::new.
    app.set_flags(gtk::gio::ApplicationFlags::HANDLES_COMMAND_LINE);

    // Handle command-line arguments in the primary instance.  Called for every
    // invocation, including the very first one (after startup).
    app.connect_command_line(|app, cmdline| {
        let args = cmdline.arguments();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            if arg.to_str() == Some("--page") {
                if let Some(page) = iter.next().and_then(|s| s.to_str()) {
                    let variant = page.to_variant();
                    app.activate_action("navigate-to", Some(&variant));
                }
                break;
            }
        }
        app.activate();
        0.into()
    });

    // 7. Connect activate signal
    app.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.present();
        }
    });

    // 8. Connect startup signal (fires only in the primary instance)
    app.connect_startup(move |app| {
        crate::resources::register_icon_theme();
        // Load custom CSS for drag-and-drop styling
        load_css();

        // Take one-shot values from their slots and start daemon-facing tasks.
        // Safe to unwrap: startup fires exactly once.
        let event_tx = event_tx_slot
            .borrow_mut()
            .take()
            .expect("[settings] daemon task already started");
        let action_rx = action_rx_slot
            .borrow_mut()
            .take()
            .expect("[settings] action writer already started");

        // Spawn daemon connection task on the tokio runtime.
        // Daemon-side subscriptions are derived from page registrations at
        // each ClientEvent::Connected (see the entity event loop below), so
        // there is no hand-maintained entity type list to forget to extend.
        let client_for_task = Arc::clone(&client_handle);
        rt_handle.spawn(async move {
            daemon_connection_task(event_tx, client_for_task, &[]).await;
            log::warn!("[settings] daemon connection task exited");
        });

        // Spawn action writer thread (OS thread for GTK->daemon write path).
        let client_for_writer = Arc::clone(&client_handle);
        std::thread::spawn(move || {
            while let Ok((action_id, urn, action, params)) = action_rx.recv() {
                // Selected-profile removal may disconnect and switch locally
                // before NetBird's remote deregistration and reconciliation.
                let timeout_ms = crate::pages::vpn::is_netbird_action(&urn, &action)
                    .then_some(if action == "remove" { 60_000 } else { 40_000 });
                let guard = client_for_writer.lock().unwrap_or_else(|e| {
                    log::warn!("[settings] client handle poisoned during action: {e}");
                    e.into_inner()
                });
                if let Some(ref client) = *guard {
                    client.trigger_action_with_timeout(urn, &action, params, action_id, timeout_ms);
                }
            }
            log::debug!("[settings] action writer thread exiting");
        });

        let entity_store = Rc::new(EntityStore::new());
        {
            let gate = action_gate.clone();
            entity_store.on_action_success(move |action_id, _| gate.release(action_id));
            let gate = action_gate.clone();
            entity_store.on_action_error(move |action_id, _| gate.release(action_id));
        }
        // Mid-session subscriptions: when a lazily constructed page registers a
        // new entity type, subscribe daemon-side and pull its snapshot right
        // away. Without this, types registered after the Connected event
        // (every page — factories build widgets on first navigation) would
        // never reach the daemon and the page would stay empty.
        {
            let client_for_hooks = Arc::clone(&client_handle);
            entity_store.set_subscription_requester(move |entity_type| {
                let guard = client_for_hooks.lock().unwrap_or_else(|e| {
                    log::warn!("[settings] client mutex poisoned, recovering: {e}");
                    e.into_inner()
                });
                if let Some(ref client) = *guard {
                    client.subscribe(entity_type);
                    client.request_status(entity_type);
                }
            });
        }
        let settings_window = SettingsWindow::new(
            app,
            &entity_store,
            &entity_action_callback,
            initial_page.as_deref(),
        );

        // Spawn entity event handler (glib context)
        let store = entity_store.clone();
        let client_for_events = Arc::clone(&client_handle);
        let event_rx_clone = event_rx.clone();
        let action_gate_for_events = action_gate.clone();
        gtk::glib::spawn_future_local(async move {
            while let Ok(event) = event_rx_clone.recv_async().await {
                match event {
                    ClientEvent::Connected => {
                        log::info!("[settings] connected to daemon");
                        action_gate_for_events.clear();
                        // Subscribe daemon-side to every entity type a page
                        // registered with the store, then pull the cached
                        // snapshot for each. Derived from actual page usage on
                        // every (re)connect.
                        let guard = client_for_events.lock().unwrap_or_else(|e| {
                            log::warn!("[settings] client mutex poisoned, recovering: {e}");
                            e.into_inner()
                        });
                        if let Some(ref client) = *guard {
                            for entity_type in store.subscribed_types() {
                                client.subscribe(&entity_type);
                                client.request_status(&entity_type);
                            }
                        }
                    }
                    ClientEvent::Disconnected => {
                        log::warn!("[settings] disconnected from daemon");
                        action_gate_for_events.clear();
                        store.handle_disconnect();
                    }
                    ClientEvent::Notification(notification) => {
                        store.handle_notification(notification);
                    }
                }
            }
            log::warn!("[settings] event receiver loop exited");
        });

        settings_window.window.present();

        // Prevent Rust from dropping before the app exits
        std::mem::forget(entity_store);
        std::mem::forget(settings_window);
    });

    Ok(app)
}

/// Load custom CSS for the settings app.
fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_resource("/com/waft/settings/settings.css");

    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        log::info!("[settings] CSS loaded successfully");
    } else {
        log::warn!("[settings] Failed to load CSS: no display found");
    }
}
