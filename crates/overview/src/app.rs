//! Pure GTK4 application shell.
//!
//! This module provides the main application entry point and window management.

use anyhow::Result;
use log::{debug, warn};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;

use adw::prelude::*;

use crate::features::session::SessionEvent;
use crate::features::toasts::{ToastManager, ToastWindow};
use crate::ipc::command::{IpcCommand, command_from_args, ipc_socket_path};
use crate::ipc::net as ipc_net;
use crate::menu_state::create_menu_store;
use crate::ui::main_window::{MainWindowInput, MainWindowWidget};
use waft_client::{
    ActionGate, ClientEvent, EntityActionCallback, EntityStore, WaftClient, daemon_connection_task,
};
use waft_protocol::{Urn, entity};

/// All entity types the overview subscribes to.
const ENTITY_TYPES: &[&str] = &[
    entity::clock::ENTITY_TYPE,
    entity::display::DARK_MODE_ENTITY_TYPE,
    entity::display::DISPLAY_ENTITY_TYPE,
    entity::display::DISPLAY_POWER_ENTITY_TYPE,
    entity::display::NIGHT_LIGHT_ENTITY_TYPE,
    entity::display::WALLPAPER_MANAGER_ENTITY_TYPE,
    entity::session::SLEEP_INHIBITOR_ENTITY_TYPE,
    entity::power::ENTITY_TYPE,
    entity::power::POWER_PROFILE_ENTITY_TYPE,
    entity::keyboard::ENTITY_TYPE,
    entity::audio::ENTITY_TYPE,
    entity::bluetooth::BluetoothAdapter::ENTITY_TYPE,
    entity::bluetooth::BluetoothDevice::ENTITY_TYPE,
    entity::network::ADAPTER_ENTITY_TYPE,
    entity::network::AIRPLANE_MODE_ENTITY_TYPE,
    entity::network::WIFI_NETWORK_ENTITY_TYPE,
    entity::network::ETHERNET_CONNECTION_ENTITY_TYPE,
    entity::network::VPN_ENTITY_TYPE,
    entity::network::TETHERING_CONNECTION_ENTITY_TYPE,
    entity::weather::ENTITY_TYPE,
    entity::ai::ENTITY_TYPE,
    entity::ai::CONFIG_ENTITY_TYPE,
    entity::session::SESSION_ENTITY_TYPE,
    entity::notification::NOTIFICATION_ENTITY_TYPE,
    entity::notification::DND_ENTITY_TYPE,
    entity::calendar::ENTITY_TYPE,
    entity::calendar::CALENDAR_SYNC_ENTITY_TYPE,
    entity::calendar::CALENDAR_SOURCE_STATUS_ENTITY_TYPE,
    entity::storage::BACKUP_METHOD_ENTITY_TYPE,
    entity::app::ENTITY_TYPE,
];

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::ENTITY_TYPES;
    use waft_protocol::entity;

    #[test]
    fn calendar_refresh_intent_survives_late_singleton_and_failed_dispatch() {
        use std::{
            cell::{Cell, RefCell},
            rc::Rc,
        };
        let urn = RefCell::new(None);
        let pending = Cell::new(true);
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        let accepted: waft_client::EntityActionCallback = Rc::new(move |_, action, params| {
            assert_eq!(action, "refresh");
            assert_eq!(params, serde_json::Value::Null);
            seen.set(seen.get() + 1);
            Some(uuid::Uuid::new_v4())
        });
        super::dispatch_calendar_refresh(&urn, &pending, &accepted);
        assert!(pending.get());
        assert_eq!(calls.get(), 0);
        *urn.borrow_mut() = Some(waft_protocol::Urn::new("eds", "calendar-sync", "singleton"));
        let rejected: waft_client::EntityActionCallback = Rc::new(|_, _, _| None);
        super::dispatch_calendar_refresh(&urn, &pending, &rejected);
        assert!(pending.get());
        super::dispatch_calendar_refresh(&urn, &pending, &accepted);
        assert!(!pending.get());
        assert_eq!(calls.get(), 1);
        super::dispatch_calendar_refresh(&urn, &pending, &accepted);
        assert_eq!(
            calls.get(),
            1,
            "one retained intent, not one request per status signal"
        );
    }
    #[test]
    fn entity_types_include_power_profiles() {
        assert!(ENTITY_TYPES.contains(&entity::power::ENTITY_TYPE));
        assert!(ENTITY_TYPES.contains(&entity::power::POWER_PROFILE_ENTITY_TYPE));
    }

    #[test]
    fn entity_types_include_toggled_entities() {
        // Every entity type rendered by the feature toggle grid must be
        // subscribed, or the daemon never routes it to the overview and the
        // toggle stays hidden.
        assert!(ENTITY_TYPES.contains(&entity::network::AIRPLANE_MODE_ENTITY_TYPE));
        assert!(ENTITY_TYPES.contains(&entity::display::DISPLAY_POWER_ENTITY_TYPE));
        assert!(ENTITY_TYPES.contains(&entity::notification::DND_ENTITY_TYPE));
        assert!(ENTITY_TYPES.contains(&entity::session::SLEEP_INHIBITOR_ENTITY_TYPE));
        assert!(ENTITY_TYPES.contains(&entity::display::DARK_MODE_ENTITY_TYPE));
        assert!(ENTITY_TYPES.contains(&entity::display::NIGHT_LIGHT_ENTITY_TYPE));
        assert!(ENTITY_TYPES.contains(&entity::display::WALLPAPER_MANAGER_ENTITY_TYPE));
        assert!(ENTITY_TYPES.contains(&entity::storage::BACKUP_METHOD_ENTITY_TYPE));
    }
}

fn dispatch_calendar_refresh(
    urn: &RefCell<Option<Urn>>,
    pending: &Cell<bool>,
    callback: &EntityActionCallback,
) {
    if pending.get()
        && let Some(urn) = urn.borrow().clone()
        && callback(urn, "refresh".into(), serde_json::Value::Null).is_some()
    {
        pending.set(false);
        debug!("[app] Queued calendar refresh request");
    }
}

fn sync_overview_color_scheme(style_manager: &adw::StyleManager, entity_store: &EntityStore) {
    if style_manager.system_supports_color_schemes() {
        style_manager.set_color_scheme(adw::ColorScheme::Default);
        return;
    }

    let dark_mode_urn = Urn::new("darkman", entity::display::DARK_MODE_ENTITY_TYPE, "default");
    if let Some(dark_mode) =
        entity_store.get_entity_typed::<entity::display::DarkMode>(&dark_mode_urn)
    {
        style_manager.set_color_scheme(if dark_mode.active {
            adw::ColorScheme::ForceDark
        } else {
            adw::ColorScheme::ForceLight
        });
    } else {
        style_manager.set_color_scheme(adw::ColorScheme::Default);
    }
}

/// Set up the overlay host app and return the GTK Application.
///
/// All async work (D-Bus connections, plugin init, daemon spawning) happens here
/// inside `Runtime::block_on()`. The caller then runs `app.run()` on the main
/// thread *outside* block_on so tokio worker threads stay healthy.
pub async fn setup() -> Result<adw::Application> {
    // CLI/IPC policy:
    // - `waft-overview` (no args): start UI + become server; if already running => exit non-zero
    // - `waft-overview toggle|show|hide`: IPC client command and exit
    let args: Vec<String> = std::env::args().collect();
    let socket = match ipc_socket_path() {
        Ok(p) => p,
        Err(e) => {
            log::error!("{e}");
            std::process::exit(2);
        }
    };

    // Client mode: send command to running instance and exit.
    if let Ok(Some(cmd)) = command_from_args(&args) {
        let res: Result<String, ipc_net::IpcNetError> = ipc_net::send_command(&socket, cmd).await;

        match res {
            Ok(reply) => {
                if !reply.is_empty() {
                    println!("{reply}");
                }
                std::process::exit(0);
            }
            Err(e) => {
                log::error!("{e}");
                std::process::exit(2);
            }
        }
    }

    let listener = match ipc_net::try_become_server(&socket).await {
        Ok(l) => l,
        Err(ipc_net::IpcNetError::AlreadyRunning) => {
            log::warn!("already running");
            std::process::exit(1);
        }
        Err(e) => {
            log::error!("{e}");
            std::process::exit(2);
        }
    };

    // Create a channel for IPC commands
    let (ipc_tx, ipc_rx) = async_channel::unbounded::<MainWindowInput>();

    // Spawn IPC server thread
    {
        let ipc_tx = ipc_tx.clone();
        thread::spawn(move || {
            let rt = match tokio::runtime::Runtime::new() {
                Ok(rt) => rt,
                Err(e) => {
                    log::error!("failed to create tokio runtime for ipc server: {e}");
                    return;
                }
            };

            let on_command = move |cmd: IpcCommand| {
                debug!("[ipc] received command: {cmd:?}");
                // Convert IPC command to window input
                let input = match cmd {
                    IpcCommand::Show => MainWindowInput::ShowOverlay,
                    IpcCommand::Hide => MainWindowInput::HideOverlay,
                    IpcCommand::Toggle => MainWindowInput::ToggleOverlay,
                    IpcCommand::Stop => MainWindowInput::StopApp,
                    IpcCommand::Ping => return,
                };

                debug!("[ipc] sending to channel...");
                match ipc_tx.try_send(input) {
                    Ok(()) => debug!("[ipc] successfully sent to UI thread"),
                    Err(e) => log::warn!("[ipc] failed to forward command to UI: {e}"),
                }
            };

            match rt.block_on(async { ipc_net::run_server(listener, on_command).await }) {
                Ok(()) => debug!("[ipc] server exited cleanly"),
                Err(e) => log::error!("[ipc] server error: {e}"),
            }
        });
    }

    // Store the IPC receiver for use in the app
    let ipc_rx = Arc::new(Mutex::new(Some(ipc_rx)));

    // Initialize i18n system
    crate::i18n::init();

    let config = Rc::new(waft_config::Config::load());

    // Create menu store for coordinating expandable menus
    let menu_store = Rc::new(create_menu_store());

    // Persistent channel for daemon events (notifications + connection state).
    // Survives daemon crashes and reconnections.
    let (daemon_event_tx, daemon_event_rx) = flume::unbounded::<ClientEvent>();
    let daemon_event_rx = Arc::new(Mutex::new(Some(daemon_event_rx)));

    // WaftClient handle: set to Some on connect, None on disconnect.
    // The entity_action_callback locks this to send actions.
    let waft_client_handle: Arc<Mutex<Option<WaftClient>>> = Arc::new(Mutex::new(None));

    // Spawn the long-running connection management task on tokio.
    // Handles initial connection, reconnection, subscription, and notification forwarding.
    {
        let client_handle = waft_client_handle.clone();
        tokio::spawn(daemon_connection_task(
            daemon_event_tx,
            client_handle,
            ENTITY_TYPES,
        ));
    }

    // Spawn session monitor in background — avoid blocking startup on system D-Bus
    let (session_event_tx, session_event_rx) = async_channel::unbounded::<SessionEvent>();
    tokio::spawn(async move {
        use crate::features::session::SessionMonitor;
        if let Some(monitor) = SessionMonitor::new().await {
            let mut rx = monitor.subscribe();
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if session_event_tx.send(event).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });

    // Create the application
    let app = adw::Application::builder()
        .application_id("com.waft.overview")
        .build();

    let ipc_rx_for_startup = ipc_rx.clone();
    let daemon_event_rx_for_startup = daemon_event_rx.clone();
    let waft_client_for_startup = waft_client_handle.clone();
    let menu_store_for_startup = menu_store.clone();
    let session_event_rx_for_startup = session_event_rx;
    let config_for_startup = config.clone();

    app.connect_startup(move |app| {
        debug!("Started gtk app");

        let menu_store = menu_store_for_startup.clone();
        let ipc_rx_slot = ipc_rx_for_startup.clone();
        let daemon_event_rx_slot = daemon_event_rx_for_startup.clone();
        let waft_client_slot = waft_client_for_startup.clone();
        let session_event_rx = session_event_rx_for_startup.clone();
        let config = config_for_startup.clone();
        let app = app.clone();

        // Block the startup signal until async work completes
        glib::MainContext::default().block_on(async move {
            // Apply CSS before creating any windows so they get correct styling
            MainWindowWidget::apply_css();

            // Create entity store for daemon notification distribution
            let entity_store = Rc::new(EntityStore::new());
            let toast_position = config.toasts.position;
            let toast_clear_on_overview_open = config.toasts.clear_on_overview_open;
            let toast_window = Rc::new(ToastWindow::new(&app, toast_position));
            let toast_resize = {
                let toast_window = toast_window.clone();
                Rc::new(move || toast_window.trigger_resize())
            };
            let toast_visibility = {
                let toast_window = toast_window.clone();
                Rc::new(move |has_toasts: bool| toast_window.update_visibility(has_toasts))
            };

            // Libadwaita's default behavior is to follow the system color-scheme
            // preference via AdwStyleManager. When the session does not expose
            // that preference (e.g. portal unavailable or unsupported), fall
            // back to Waft's dark-mode entity so the overview still tracks the
            // effective light/dark state.
            let style_manager = adw::StyleManager::default();
            let sync_theme = {
                let style_manager = style_manager.clone();
                let entity_store = entity_store.clone();
                Rc::new(move || sync_overview_color_scheme(&style_manager, &entity_store))
            };
            entity_store.subscribe_type(entity::display::DARK_MODE_ENTITY_TYPE, {
                let sync_theme = sync_theme.clone();
                move || sync_theme()
            });
            style_manager.connect_notify_local(Some("system-supports-color-schemes"), {
                let sync_theme = sync_theme.clone();
                move |_, _| sync_theme()
            });
            glib::idle_add_local_once(move || sync_theme());

            // Entity action callback routes actions from components back through WaftClient.
            let waft_client_for_entity_actions = waft_client_slot.clone();
            let raw_entity_action_callback: EntityActionCallback =
                Rc::new(move |urn, action_name, params| {
                    debug!("[entity] Entity action on {urn}: {action_name}");
                    let guard = match waft_client_for_entity_actions.lock() {
                        Ok(g) => g,
                        Err(e) => {
                            warn!("[entity] WaftClient mutex poisoned, recovering: {e}");
                            e.into_inner()
                        }
                    };
                    if let Some(ref client) = *guard {
                        Some(client.trigger_action(urn, &action_name, params))
                    } else {
                        warn!("[entity] WaftClient not available for entity action");
                        None
                    }
                });
            let action_gate = ActionGate::new();
            let entity_action_callback = action_gate.wrap(&raw_entity_action_callback);
            {
                let gate = action_gate.clone();
                entity_store.on_action_success(move |action_id, _| gate.release(action_id));
                let gate = action_gate.clone();
                entity_store.on_action_error(move |action_id, _| gate.release(action_id));
            }

            let toast_manager = Rc::new(ToastManager::new(
                toast_window.container.clone(),
                entity_action_callback.clone(),
                toast_resize,
                toast_visibility,
                toast_position,
                toast_clear_on_overview_open,
            ));
            let toast_manager_for_visibility = toast_manager.clone();

            // Create the main window
            let main_window = MainWindowWidget::new(
                &app,
                &menu_store,
                &entity_store,
                &entity_action_callback,
            );

            // Connect stop handler
            let app_for_stop = app.clone();
            main_window.connect_stop(move || {
                app_for_stop.quit();
            });

            // Also handle Escape/focus-loss hides, which bypass the IPC handlers.
            let menu_store_for_hide = menu_store.clone();
            let toast_manager_for_hide = toast_manager.clone();
            main_window.connect_hide_complete(move || {
                toast_manager_for_hide.set_overview_visible(false);
                menu_store_for_hide.emit(waft_core::menu_state::MenuOp::CloseAll);
            });

            // URN of the calendar-sync singleton entity, captured when first received.
            // Used to send the "refresh" action unconditionally when the overlay opens.
            // The plugin (waft-eds-daemon) is authoritative for debounce logic.
            let calendar_sync_urn: Rc<RefCell<Option<Urn>>> = Rc::new(RefCell::new(None));
            let calendar_refresh_pending = Rc::new(Cell::new(false));

            // Subscribe to calendar-sync entities to capture the singleton URN.
            {
                let urn_slot = calendar_sync_urn.clone();
                let pending = calendar_refresh_pending.clone();
                let callback = entity_action_callback.clone();
                let store_clone = entity_store.clone();
                let capture_urn = {
                    let urn_slot = urn_slot.clone();
                    let store_clone = store_clone.clone();
                    move || {
                        let entities = store_clone
                            .get_entities_typed::<entity::calendar::CalendarSync>(
                                entity::calendar::CALENDAR_SYNC_ENTITY_TYPE,
                            );
                        if let Some((urn, _)) = entities.first() {
                            *urn_slot.borrow_mut() = Some(urn.clone());
                            dispatch_calendar_refresh(&urn_slot, &pending, &callback);
                        }
                    }
                };
                entity_store.subscribe_type(
                    entity::calendar::CALENDAR_SYNC_ENTITY_TYPE,
                    capture_urn.clone(),
                );
                // Initial reconciliation: the entity may already be cached before
                // the subscription was registered (CLAUDE.md EntityStore pattern).
                glib::idle_add_local_once(capture_urn);
            }

            // Setup IPC receiver BEFORE plugin widget creation
            // This ensures toggle commands are processed immediately, even if plugins are slow to init
            if let Ok(mut rx_slot) = ipc_rx_slot.lock()
                && let Some(rx) = rx_slot.take() {
                    let window = main_window.window.clone();
                    let animation = main_window.animation.clone();
                    let progress = main_window.animation_progress.clone();
                    let animating_hide = main_window.animating_hide.clone();
                    let urn_for_show = calendar_sync_urn.clone();
                    let pending_for_show = calendar_refresh_pending.clone();
                    let action_cb_for_show = entity_action_callback.clone();
                    glib::spawn_future_local(async move {
                        while let Ok(input) = rx.recv().await {
                            match input {
                                MainWindowInput::ShowOverlay => {
                                    animating_hide.set(false);
                                    toast_manager_for_visibility.set_overview_visible(true);
                                    window.set_visible(true);
                                    window.present();
                                    animation.set_value_from(progress.get());
                                    animation.set_value_to(1.0);
                                    animation.set_easing(adw::Easing::EaseOutCubic);
                                    animation.play();

                                    // Trigger a calendar backend refresh unconditionally.
                                    // The EDS plugin is authoritative for debounce logic.
                                    pending_for_show.set(true);
                                    dispatch_calendar_refresh(
                                        &urn_for_show,
                                        &pending_for_show,
                                        &action_cb_for_show,
                                    );
                                }
                                MainWindowInput::HideOverlay => {
                                    if window.is_visible() && !animating_hide.get() {
                                        toast_manager_for_visibility.set_overview_visible(false);
                                        animating_hide.set(true);
                                        animation.set_value_from(progress.get());
                                        animation.set_value_to(0.0);
                                        animation.set_easing(adw::Easing::EaseInCubic);
                                        animation.play();
                                    }
                                }
                                MainWindowInput::ToggleOverlay => {
                                    if window.is_visible() && !animating_hide.get() {
                                        toast_manager_for_visibility.set_overview_visible(false);
                                        animating_hide.set(true);
                                        animation.set_value_from(progress.get());
                                        animation.set_value_to(0.0);
                                        animation.set_easing(adw::Easing::EaseInCubic);
                                        animation.play();
                                    } else {
                                        animating_hide.set(false);
                                        toast_manager_for_visibility.set_overview_visible(true);
                                        window.set_visible(true);
                                        window.present();
                                        animation.set_value_from(progress.get());
                                        animation.set_value_to(1.0);
                                        animation.set_easing(adw::Easing::EaseOutCubic);
                                        animation.play();

                                        // Trigger a calendar backend refresh unconditionally.
                                        // The EDS plugin is authoritative for debounce logic.
                                        pending_for_show.set(true);
                                        dispatch_calendar_refresh(
                                            &urn_for_show,
                                            &pending_for_show,
                                            &action_cb_for_show,
                                        );
                                    }
                                }
                                MainWindowInput::StopApp => {
                                    if let Some(app) = window.application() {
                                        app.quit();
                                    }
                                }
                                MainWindowInput::RequestHide => {
                                    if window.is_visible() && !animating_hide.get() {
                                        toast_manager_for_visibility.set_overview_visible(false);
                                        animating_hide.set(true);
                                        animation.set_value_from(progress.get());
                                        animation.set_value_to(0.0);
                                        animation.set_easing(adw::Easing::EaseInCubic);
                                        animation.play();
                                    }
                                }
                            }
                        }
                        warn!("[ipc] IPC receiver loop exited — overlay will no longer respond to IPC commands");
                    });
                }

            // Setup session lock/unlock receiver (from background tokio task)
            {
                let window_for_session = main_window.window.clone();
                let animation_for_session = main_window.animation.clone();
                let progress_for_session = main_window.animation_progress.clone();
                let animating_hide_for_session = main_window.animating_hide.clone();
                let toast_manager_for_session = toast_manager.clone();

                glib::spawn_future_local(async move {
                    while let Ok(event) = session_event_rx.recv().await {
                        match event {
                            SessionEvent::Lock => {
                                debug!("[app] Session lock detected");
                                animation_for_session.pause();
                                animating_hide_for_session.set(false);
                                toast_manager_for_session.set_overview_visible(false);
                                window_for_session.set_visible(false);
                            }
                            SessionEvent::Unlock => {
                                debug!("[app] Session unlock detected");
                                progress_for_session.set(0.0);
                                animating_hide_for_session.set(false);
                            }
                        }
                    }
                    warn!("[session] Session event receiver loop exited");
                });
            }

            // Setup daemon event receiver.
            // The daemon_connection_task sends ClientEvent through a persistent
            // flume channel that survives daemon crashes and reconnections.
            if let Ok(mut rx_slot) = daemon_event_rx_slot.lock()
                && let Some(event_rx) = rx_slot.take() {
                    let store_for_events = entity_store.clone();
                    let toast_manager = toast_manager.clone();
                    let clip_for_events = main_window.clip.clone();
                    let urn_for_connect = calendar_sync_urn.clone();
                    let pending_for_connect = calendar_refresh_pending.clone();
                    let refresh_callback = entity_action_callback.clone();
                    // Start with UI disabled — the connection task will send Connected
                    // once the daemon is reachable.
                    clip_for_events.set_sensitive(false);
                    glib::spawn_future_local(async move {
                        while let Ok(event) = event_rx.recv_async().await {
                            match event {
                                ClientEvent::Notification(ref notification) => {
                                    match notification {
                                        waft_protocol::AppNotification::EntityUpdated { urn, data, .. } => {
                                            let entity_type = urn.entity_type();
                                            if entity_type == "notification"
                                                && let Ok(notification) = serde_json::from_value::<waft_protocol::entity::notification::Notification>(data.clone())
                                            {
                                                toast_manager.handle_notification(urn.clone(), notification);
                                            } else if entity_type == "dnd"
                                                && let Ok(dnd) = serde_json::from_value::<waft_protocol::entity::notification::Dnd>(data.clone())
                                            {
                                                toast_manager.handle_dnd(&dnd);
                                            }
                                        }
                                        waft_protocol::AppNotification::EntityRemoved { urn, .. } => {
                                            if urn.entity_type() == "notification" {
                                                toast_manager.handle_entity_removed(urn);
                                            }
                                        }
                                        waft_protocol::AppNotification::EntityStale { urn, .. }
                                        | waft_protocol::AppNotification::EntityOutdated { urn, .. }
                                            if urn.entity_type() == "notification" =>
                                        {
                                            toast_manager.handle_entity_removed(urn);
                                        }
                                        _ => {}
                                    }
                                    store_for_events.handle_notification(notification.clone());
                                }
                                ClientEvent::Connected => {
                                    log::info!("[app] daemon connected, enabling UI");
                                    action_gate.clear();
                                    clip_for_events.set_sensitive(true);
                                    dispatch_calendar_refresh(
                                        &urn_for_connect,
                                        &pending_for_connect,
                                        &refresh_callback,
                                    );
                                }
                                ClientEvent::Disconnected => {
                                    log::info!("[app] daemon disconnected, disabling UI");
                                    action_gate.clear();
                                    crate::features::toasts::reset_notification_session(&store_for_events, &toast_manager);
                                    clip_for_events.set_sensitive(false);
                                    store_for_events.handle_disconnect();
                                }
                            }
                        }
                        log::warn!("[app] daemon event receiver loop exited");
                    });
                }

            // Keep the main window and toast window alive by leaking them
            std::mem::forget(main_window);
            std::mem::forget(toast_window);
            std::mem::forget(toast_manager);
        });
    });

    // Override default activate handler so the window is not presented
    // on first launch — visibility is controlled via IPC commands.
    app.connect_activate(|_| {});

    Ok(app)
}
