//! Full-dict NM connection profile updates.
//!
//! NM's `Settings.Connection.Update` replaces the whole profile, so a
//! delta-only dict fails with `MissingProperty: connection.id` — and a delta
//! that somehow passed validation would drop every section absent from the
//! dict (security settings included). Both callers (wifi `update-settings`,
//! vpn `update-settings`) therefore read the current profile with
//! `GetSettings`, apply their overlay on top, and send the FULL merged dict.
//! Secret-flagged properties (PSK, private keys) are absent from
//! `GetSettings` output and preserved by NM across updates.

use std::collections::HashMap;

use anyhow::{Context, Result};
use zbus::Connection;
use zbus::zvariant::OwnedValue;

use crate::dbus_property::{NM_SERVICE, NM_SETTINGS_CONNECTION_INTERFACE};

/// Apply an overlay (section -> key -> value) and an optional autoconnect
/// change to a connection by sending the FULL merged settings dict to NM
/// `Update`.
pub async fn update_connection_full(
    conn: &Connection,
    connection_path: &str,
    existing: &HashMap<String, HashMap<String, OwnedValue>>,
    overlay: HashMap<String, HashMap<String, OwnedValue>>,
    autoconnect: Option<bool>,
) -> Result<()> {
    let mut full = existing.clone();
    if let Some(autoconnect) = autoconnect {
        full.entry("connection".to_string())
            .or_default()
            .insert("autoconnect".to_string(), OwnedValue::from(autoconnect));
    }
    for (section, entries) in overlay {
        let target = full.entry(section).or_default();
        for (key, value) in entries {
            target.insert(key, value);
        }
    }

    let proxy = zbus::Proxy::new(
        conn,
        NM_SERVICE,
        connection_path,
        NM_SETTINGS_CONNECTION_INTERFACE,
    )
    .await
    .context("Failed to create Settings.Connection proxy")?;
    proxy
        .call::<_, HashMap<String, HashMap<String, OwnedValue>>, ()>("Update", &full)
        .await
        .map_err(|e| anyhow::anyhow!("NM connection Update failed: {e}"))?;
    Ok(())
}
