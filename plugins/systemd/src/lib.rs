//! Systemd daemon -- system power, session management, user service monitoring,
//! and user timer management.
//!
//! Provides a session entity with the current user's name and display,
//! user-service entities for systemd user services, and user-timer entities
//! for systemd user timers defined in `~/.config/systemd/user/`.
//! Handles power and session actions via D-Bus calls to systemd-logind.
//! Monitors user services and timers via D-Bus on the session bus.
//!
//! Session actions:
//! - `lock` - Lock the current session
//! - `logout` - Terminate the current session
//! - `reboot` - Reboot the system
//! - `shutdown` - Power off the system
//! - `suspend` - Suspend the system
//!
//! User service actions:
//! - `start` - Start a user service
//! - `stop` - Stop a user service
//! - `enable` - Enable a user service on login
//! - `disable` - Disable a user service on login
//!
//! User timer actions:
//! - `enable` - Enable a user timer
//! - `disable` - Disable a user timer
//! - `start` - Run the timer's associated service now
//! - `stop` - Stop the timer's associated service
//! - `create` - Create a new timer from JSON params
//! - `update` - Update an existing timer's unit files
//! - `delete` - Stop, disable, and remove timer unit files
//!
//! Configuration (in ~/.config/waft/config.toml):
//! ```toml
//! [[plugins]]
//! id = "systemd"
//! ```
//!
//! Module layout: [`plugin`] holds the plugin struct, the `Plugin`
//! implementation, and the D-Bus/inotify monitors; [`timers`] enumerates and
//! writes user timer units; [`units`] is the pure unit-file layer (naming,
//! parsing, unit content generation).

pub mod plugin;
pub mod timers;
pub mod units;

use std::sync::LazyLock;

const LOGIN1_DESTINATION: &str = "org.freedesktop.login1";
const LOGIN1_MANAGER_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_MANAGER_INTERFACE: &str = "org.freedesktop.login1.Manager";
const LOGIN1_SESSION_INTERFACE: &str = "org.freedesktop.login1.Session";

const SYSTEMD1_DESTINATION: &str = "org.freedesktop.systemd1";
const SYSTEMD1_MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD1_MANAGER_INTERFACE: &str = "org.freedesktop.systemd1.Manager";
const IFACE_PROPERTIES: &str = "org.freedesktop.DBus.Properties";

// D-Bus tuple type for ListUnitsByPatterns response fields:
// name, description, load_state, active_state, sub_state,
// followed_by, object_path, queued_job_id, job_type, job_object_path
type UnitTuple = (
    String,
    String,
    String,
    String,
    String,
    String,
    zbus::zvariant::OwnedObjectPath,
    u32,
    String,
    zbus::zvariant::OwnedObjectPath,
);


static I18N: LazyLock<waft_i18n::I18n> = LazyLock::new(|| {
    waft_i18n::I18n::new(&[
        ("en-US", include_str!("../locales/en-US/systemd.ftl")),
        ("cs-CZ", include_str!("../locales/cs-CZ/systemd.ftl")),
    ])
});

pub(crate) fn i18n() -> &'static waft_i18n::I18n {
    &I18N
}

/// Entry point for the daemon binary: manifest handling, logging, tokio
/// runtime, and the plugin lifecycle live in [`waft_plugin::PluginRunner`].
pub fn run() -> anyhow::Result<()> {
    use waft_plugin::*;
    use waft_protocol::entity::session;

    PluginRunner::new(
        "systemd",
        &[
            session::SESSION_ENTITY_TYPE,
            session::USER_SERVICE_ENTITY_TYPE,
            session::USER_TIMER_ENTITY_TYPE,
        ],
    )
    .exclusive(&["start", "stop", "enable", "disable"])
    .i18n(i18n(), "plugin-name", "plugin-description")
    .run(|notifier| async move {
        let plugin = crate::plugin::SystemdPlugin::new(notifier).await?;
        Ok(plugin)
    })
}
