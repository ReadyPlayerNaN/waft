//! VPN operations: profile discovery, activation, deactivation, state refresh.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::{Context, Result};
#[cfg(test)]
use nmrs::models::DeviceState as NmDeviceState;
use zbus::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

use crate::dbus_property::{
    NM_CONNECTION_ACTIVE_INTERFACE, NM_INTERFACE, NM_PATH, NM_SERVICE,
    NM_SETTINGS_CONNECTION_INTERFACE, NM_VPN_CONNECTION_INTERFACE,
};

use crate::state::{NmState, VpnConnectionInfo, VpnState};

/// Returns true if the NM connection type should be treated as a VPN.
pub fn is_vpn_type(conn_type: &str) -> bool {
    conn_type == "vpn" || conn_type == "wireguard"
}

/// A saved VPN connection profile.
#[derive(Debug, Clone)]
pub struct VpnProfileInfo {
    pub path: String,
    pub uuid: String,
    pub name: String,
    /// NM connection type: "vpn" or "wireguard".
    pub conn_type: String,
    pub service_type: Option<String>,
    pub interface_name: Option<String>,
    pub generated: bool,
}

// ---------------------------------------------------------------------------
// VPN profile management (import / remove)

/// VPN configuration flavour of an import file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VpnImportType {
    OpenVpn,
    WireGuard,
}

/// Detect the VPN import flavour from a configuration file extension.
pub fn detect_import_type(path: &str) -> Result<VpnImportType> {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "ovpn" => Ok(VpnImportType::OpenVpn),
        "conf" => Ok(VpnImportType::WireGuard),
        other => Err(anyhow::anyhow!(
            "Unsupported VPN configuration extension: .{other} (expected .ovpn or .conf)"
        )),
    }
}

/// Import a VPN configuration file into NetworkManager via `nmcli`.
///
/// nmcli imports the profile without activating it; `.ovpn` maps to OpenVPN,
/// `.conf` to WireGuard.
pub async fn import_vpn_config(path: &str) -> Result<()> {
    let type_name = match detect_import_type(path)? {
        VpnImportType::OpenVpn => "openvpn",
        VpnImportType::WireGuard => "wireguard",
    };
    let output = tokio::process::Command::new("nmcli")
        .args(["connection", "import", "type", type_name, "file", path])
        .output()
        .await
        .context("Failed to run nmcli")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("nmcli import failed: {}", stderr.trim());
    }
    Ok(())
}

/// Delete a saved VPN profile from NetworkManager.
pub async fn remove_vpn_profile(nm: &nmrs::NetworkManager, name: &str) -> Result<()> {
    nm.forget_vpn(name)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to delete VPN profile '{name}': {e}"))
}

// ---------------------------------------------------------------------------
// WireGuard profile settings (read + update)

/// Read WireGuard profile settings from NM for a saved connection.
/// Returns `None` when the profile read fails (logged by the caller) or the
/// profile is not WireGuard.
pub async fn get_wg_details(
    nm: &nmrs::NetworkManager,
    uuid: &str,
) -> Option<crate::state::WgProfileDetails> {
    let raw = nm.get_saved_connection_raw(uuid).await.ok()?;
    Some(extract_wg_details(&raw))
}

fn owned_str(v: &zbus::zvariant::OwnedValue) -> Option<String> {
    String::try_from(v.clone()).ok()
}

fn owned_u32(v: &zbus::zvariant::OwnedValue) -> Option<u32> {
    u32::try_from(v.clone()).ok()
}

fn owned_bool(v: &zbus::zvariant::OwnedValue) -> Option<bool> {
    bool::try_from(v.clone()).ok()
}

/// Format an NM IPv4 u32 as dotted quad.
///
/// NM's D-Bus `ipv4` u32 fields surface through zbus in the byte order the
/// wire carries them; on this stack the dotted quad is the little-endian
/// interpretation (verified against `busctl GetSettings` for a profile with
/// DNS 192.168.3.1). This matches nmrs' own IPv4 handling elsewhere.
fn ipv4_u32_to_string(ip: u32) -> String {
    let [a, b, c, d] = ip.to_le_bytes();
    format!("{a}.{b}.{c}.{d}")
}

/// Parse a dotted quad into an NM IPv4 u32 (little-endian byte order).
fn parse_ipv4_to_u32(s: &str) -> Option<u32> {
    let parts: Vec<u8> = s.split('.').filter_map(|p| p.parse().ok()).collect();
    if parts.len() == 4 {
        Some(u32::from_le_bytes([parts[0], parts[1], parts[2], parts[3]]))
    } else {
        None
    }
}

/// Parse a CIDR address like "10.99.99.2/32" into (NM IPv4 u32, prefix).
fn parse_cidr_address(s: &str) -> Option<(u32, u32)> {
    let (ip, prefix) = s.split_once('/')?;
    let prefix: u32 = prefix.parse().ok()?;
    if prefix > 32 {
        return None;
    }
    Some((parse_ipv4_to_u32(ip)?, prefix))
}

/// Parse a whitespace/comma separated DNS list into NM IPv4 u32s.
fn parse_dns_list(s: &str) -> Vec<u32> {
    s.split([',', ' '])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .filter_map(parse_ipv4_to_u32)
        .collect()
}

/// Extract WireGuard profile settings from a raw NM `GetSettings` map.
/// Missing keys stay `None`; peer fields describe the first peer.
pub fn extract_wg_details(
    raw: &std::collections::HashMap<String, std::collections::HashMap<String, zbus::zvariant::OwnedValue>>,
) -> crate::state::WgProfileDetails {
    use crate::state::WgProfileDetails;

    // NM's default for a missing `autoconnect` key is enabled.
    let mut details = WgProfileDetails {
        autoconnect: raw
            .get("connection")
            .and_then(|connection| connection.get("autoconnect"))
            .and_then(owned_bool)
            .or(Some(true)),
        ..Default::default()
    };

    if let Some(ipv4) = raw.get("ipv4") {
        if let Some(addresses) = ipv4.get("addresses")
            && let Ok(rows) = Vec::<Vec<u32>>::try_from(addresses.clone())
            && let Some(first) = rows.first()
            && first.len() >= 2
        {
            details.address = Some(format!(
                "{}/{}",
                ipv4_u32_to_string(first[0]),
                first[1]
            ));
        }
        if let Some(dns) = ipv4.get("dns")
            && let Ok(servers) = Vec::<u32>::try_from(dns.clone())
            && !servers.is_empty()
        {
            details.dns = Some(
                servers
                    .iter()
                    .map(|ip| ipv4_u32_to_string(*ip))
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
    }

    if let Some(wireguard) = raw.get("wireguard")
        && let Some(peers_val) = wireguard.get("peers")
        && let Ok(peers) = Vec::<std::collections::HashMap<String, zbus::zvariant::OwnedValue>>::try_from(peers_val.clone())
        && let Some(peer) = peers.first()
    {
        details.endpoint = peer.get("endpoint").and_then(owned_str);
        if let Some(allowed) = peer.get("allowed-ips")
            && let Ok(ips) = Vec::<String>::try_from(allowed.clone())
        {
            details.allowed_ips = Some(ips.join(", "));
        }
        details.keepalive = peer.get("persistent-keepalive").and_then(owned_u32);
    }
    // WireGuard MTU lives in the wireguard setting, not ipv4.mtu.
    if let Some(wireguard) = raw.get("wireguard") {
        details.mtu = wireguard.get("mtu").and_then(owned_u32);
    }

    details
}

/// Parsed `update-settings` action parameters for a WireGuard profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WgSettingsUpdate {
    pub autoconnect: Option<bool>,
    pub address: Option<String>,
    pub dns: Option<String>,
    pub mtu: Option<u32>,
    pub endpoint: Option<String>,
    pub allowed_ips: Option<String>,
    pub keepalive: Option<u32>,
}

/// Whether the update carries WireGuard-only fields (address, DNS, MTU,
/// endpoint, allowed IPs, keepalive). `autoconnect` and the profile name
/// apply to every VPN technology.
pub fn wg_update_touches_wireguard(update: &WgSettingsUpdate) -> bool {
    update.address.is_some()
        || update.dns.is_some()
        || update.mtu.is_some()
        || update.endpoint.is_some()
        || update.allowed_ips.is_some()
        || update.keepalive.is_some()
}

/// Parse `update-settings` action parameters. Absent keys stay `None` (no
/// change); present keys are applied.
pub fn parse_wg_settings_update(params: &serde_json::Value) -> WgSettingsUpdate {
    WgSettingsUpdate {
        autoconnect: params.get("autoconnect").and_then(serde_json::Value::as_bool),
        address: params
            .get("address")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        dns: params
            .get("dns")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        mtu: params
            .get("mtu")
            .and_then(serde_json::Value::as_u64)
            .map(|v| v.min(u32::MAX as u64) as u32),
        endpoint: params
            .get("endpoint")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        allowed_ips: params
            .get("allowed_ips")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        keepalive: params
            .get("keepalive")
            .and_then(serde_json::Value::as_u64)
            .map(|v| v.min(u32::MAX as u64) as u32),
    }
}

/// Build the NM settings overlay for a `update-settings` request.
///
/// Peer settings modify the FIRST existing peer in place (preserving its
/// public key and preshared key); when the profile has no peers yet a fresh
/// peer dict is created from the requested fields alone.
pub fn build_wg_settings_overlay(
    existing: &std::collections::HashMap<String, std::collections::HashMap<String, zbus::zvariant::OwnedValue>>,
    update: &WgSettingsUpdate,
) -> Result<
    std::collections::HashMap<String, std::collections::HashMap<String, zbus::zvariant::OwnedValue>>,
> {
    use anyhow::bail;
    use zbus::zvariant::{OwnedValue, Value};

    let mut overlay: std::collections::HashMap<
        String,
        std::collections::HashMap<String, OwnedValue>,
    > = std::collections::HashMap::new();

    if let Some(address) = &update.address {
        let Some((ip, prefix)) = parse_cidr_address(address) else {
            bail!("Invalid tunnel address '{address}' (expected CIDR form, e.g. 10.0.0.2/32)");
        };
        let rows = vec![vec![ip, prefix, 0u32]];
        overlay
            .entry("ipv4".to_string())
            .or_default()
            .insert(
                "addresses".to_string(),
                Value::from(rows)
                    .try_into()
                    .expect("Vec<Vec<u32>> is a valid zvariant Value"),
            );
    }

    if let Some(dns) = &update.dns {
        let servers = parse_dns_list(dns);
        overlay
            .entry("ipv4".to_string())
            .or_default()
            .insert(
                "dns".to_string(),
                Value::from(servers)
                    .try_into()
                    .expect("Vec<u32> is a valid zvariant Value"),
            );
    }

    if let Some(mtu) = update.mtu {
        overlay
            .entry("wireguard".to_string())
            .or_default()
            .insert("mtu".to_string(), OwnedValue::from(mtu));
    }

    let peer_update_requested = update.endpoint.is_some()
        || update.allowed_ips.is_some()
        || update.keepalive.is_some();
    if peer_update_requested {
        // Preserve the existing first peer (public key, preshared key, ...).
        let mut peer: std::collections::HashMap<String, OwnedValue> = existing
            .get("wireguard")
            .and_then(|wg| wg.get("peers"))
            .and_then(|peers_val| {
                Vec::<std::collections::HashMap<String, OwnedValue>>::try_from(peers_val.clone())
                    .ok()
            })
            .and_then(|peers| peers.first().cloned())
            .unwrap_or_default();

        if let Some(endpoint) = &update.endpoint {
            peer.insert(
                "endpoint".to_string(),
                Value::from(endpoint.as_str())
                    .try_into()
                    .expect("String is a valid zvariant Value"),
            );
        }
        if let Some(allowed) = &update.allowed_ips {
            let ips: Vec<String> = allowed
                .split([',', ' '])
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect();
            peer.insert(
                "allowed-ips".to_string(),
                Value::from(ips)
                    .try_into()
                    .expect("Vec<String> is a valid zvariant Value"),
            );
        }
        if let Some(keepalive) = update.keepalive {
            peer.insert(
                "persistent-keepalive".to_string(),
                OwnedValue::from(keepalive),
            );
        }
        let peers = vec![peer];
        overlay
            .entry("wireguard".to_string())
            .or_default()
            .insert(
                "peers".to_string(),
                Value::from(peers)
                    .try_into()
                    .expect("Vec<HashMap> is a valid zvariant Value"),
            );
    }

    Ok(overlay)
}

/// List all saved VPN connection profiles from NetworkManager.
pub async fn get_vpn_profiles(conn: &Connection, nm: &nmrs::NetworkManager) -> Result<Vec<VpnProfileInfo>> {
    let saved = nm.list_saved_connections().await?;
    let mut profiles = Vec::new();
    for saved in saved.into_iter().filter(|saved| is_vpn_type(&saved.connection_type)) {
        let generated = if saved.unsaved && saved.connection_type == "wireguard" {
            // NM_SETTINGS_CONNECTION_FLAG_NM_GENERATED. An unsaved user-created
            // profile is not equivalent to a profile synthesized for a device.
            match crate::dbus_property::get_property::<u32>(conn, saved.path.as_str(), crate::dbus_property::NM_SETTINGS_CONNECTION_INTERFACE, "Flags").await {
                Ok(flags) => flags & 0x02 != 0,
                Err(error) => {
                    log::debug!("[nm] Unable to identify generated VPN profile {}: {error:#}", saved.uuid);
                    false
                }
            }
        } else {
            false
        };
        profiles.push(VpnProfileInfo {
            path: saved.path.to_string(),
            uuid: saved.uuid,
            name: saved.id,
            conn_type: saved.connection_type,
            service_type: match saved.summary {
                nmrs::SettingsSummary::Vpn { service_type, .. } => Some(service_type),
                _ => None,
            },
            interface_name: saved.interface_name,
            generated,
        });
    }
    Ok(profiles)
}

#[cfg(test)]
fn nmrs_vpn_state_to_plugin_state(state: &NmDeviceState, active: bool) -> VpnState {
    match state {
        NmDeviceState::Prepare
        | NmDeviceState::Config
        | NmDeviceState::NeedAuth
        | NmDeviceState::IpConfig
        | NmDeviceState::IpCheck
        | NmDeviceState::Secondaries => VpnState::Connecting,
        NmDeviceState::Activated => VpnState::Connected,
        NmDeviceState::Deactivating => VpnState::Disconnecting,
        // nmrs currently exposes NM ActiveConnection.State through the DeviceState field
        // for VPNs, so active connections often arrive as Other(1..=4) instead of the
        // usual device-state domain. Interpret those codes using the plugin's
        // ActiveConnection-state mapping to avoid getting stuck at Disconnected.
        NmDeviceState::Other(code) => VpnState::from_active_state(*code),
        _ if active => VpnState::Connected,
        _ => VpnState::Disconnected,
    }
}

/// Refuse direct NetBird actions while NetworkManager controls NetBird.
pub(crate) async fn check_netbird_controller() -> Result<()> {
    let conn = Connection::system().await?;
    if let Some(name) = active_nm_netbird(&conn)
        .await
        .context("Could not check for a competing NetworkManager VPN")?
    {
        anyhow::bail!(
            "Disconnect the NetworkManager VPN '{name}' in your NetworkManager client before using Waft's direct NetBird controls"
        );
    }
    Ok(())
}

/// Find a competing NetworkManager NetBird controller, including one still activating.
/// Read active settings directly rather than relying on the saved VPN inventory.
pub(crate) async fn active_nm_netbird(conn: &Connection) -> Result<Option<String>> {
    let nm = zbus::Proxy::new(conn, NM_SERVICE, NM_PATH, NM_INTERFACE).await?;
    let paths: Vec<OwnedObjectPath> = nm.get_property("ActiveConnections").await?;
    for path in paths {
        let active = zbus::Proxy::new(conn, NM_SERVICE, path, NM_CONNECTION_ACTIVE_INTERFACE).await?;
        let kind: String = active.get_property("Type").await?;
        if kind != "vpn" {
            continue;
        }
        let name: String = active.get_property("Id").await?;
        let settings_path: OwnedObjectPath = active.get_property("Connection").await?;
        let settings_proxy = zbus::Proxy::new(
            conn,
            NM_SERVICE,
            settings_path,
            NM_SETTINGS_CONNECTION_INTERFACE,
        ).await?;
        let settings: HashMap<String, HashMap<String, OwnedValue>> = settings_proxy
            .call("GetSettings", &())
            .await
            .with_context(|| format!("Could not identify the provider of active VPN '{name}'"))?;
        if vpn_service_type(&settings)? == crate::netbird::NM_NETBIRD_SERVICE {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

fn vpn_service_type(settings: &HashMap<String, HashMap<String, OwnedValue>>) -> Result<&str> {
    let value = settings.get("vpn").and_then(|vpn| vpn.get("service-type"))
        .context("Active NetworkManager VPN did not report its service type")?;
    <&str>::try_from(value).context("Active NetworkManager VPN reported an invalid service type")
}

/// Get active VPN states from NetworkManager keyed by UUID.
pub async fn get_active_vpn_connections(_conn: &Connection) -> Result<HashMap<String, VpnState>> {
    // Use a fresh system-bus connection here. Reusing the long-lived plugin
    // connection has proven too stale around rapid VPN transitions.
    let conn = Connection::system().await?;
    get_active_vpn_connections_on(&conn).await
}

/// Active VPN states read over an explicit connection (injectable for tests).
async fn get_active_vpn_connections_on(conn: &Connection) -> Result<HashMap<String, VpnState>> {
    let nm = zbus::Proxy::new(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
    )
    .await?;

    let active_paths: Vec<OwnedObjectPath> = nm.get_property("ActiveConnections").await?;
    let mut states = HashMap::new();

    for path in active_paths {
        let Ok(active) = zbus::Proxy::new(
            conn,
            "org.freedesktop.NetworkManager",
            path.clone(),
            "org.freedesktop.NetworkManager.Connection.Active",
        )
        .await
        else {
            continue;
        };

        let conn_type: String = match active.get_property("Type").await {
            Ok(value) => value,
            Err(error) => {
                log::debug!("[nm] Active connection {path:?} disappeared before Type: {error}");
                continue;
            }
        };
        if !is_vpn_type(&conn_type) {
            continue;
        }

        let uuid: String = match active.get_property("Uuid").await {
            Ok(value) => value,
            Err(error) => {
                log::debug!("[nm] VPN connection {path:?} disappeared before UUID: {error}");
                continue;
            }
        };
        let state_code: u32 = match active.get_property("State").await {
            Ok(value) => value,
            Err(error) => {
                log::debug!("[nm] VPN connection {uuid} disappeared before State: {error}");
                continue;
            }
        };

        // VPN.Connection.VpnState is more precise than the generic active
        // connection state, especially for VPN failures while the wrapper
        // remains activated.
        let vpn_state =
            match zbus::Proxy::new(conn, NM_SERVICE, path.clone(), NM_VPN_CONNECTION_INTERFACE)
                .await
            {
                Ok(vpn) => vpn
                    .get_property::<u32>("VpnState")
                    .await
                    .ok()
                    .map(VpnState::from_vpn_state),
                Err(_) => None,
            };
        states.insert(
            uuid,
            vpn_state.unwrap_or_else(|| VpnState::from_active_state(state_code)),
        );
    }

    Ok(states)
}

pub async fn activate_vpn_by_uuid(conn: &Connection, uuid: &str) -> Result<()> {
    let settings = zbus::Proxy::new(
        conn,
        NM_SERVICE,
        "/org/freedesktop/NetworkManager/Settings",
        "org.freedesktop.NetworkManager.Settings",
    )
    .await
    .context("Failed to create NM settings proxy")?;

    let (conn_path,): (OwnedObjectPath,) = settings
        .call("GetConnectionByUuid", &(uuid,))
        .await
        .with_context(|| format!("failed to look up VPN connection {uuid}"))?;

    let proxy = zbus::Proxy::new(conn, NM_SERVICE, NM_PATH, NM_INTERFACE)
        .await
        .context("Failed to create NM proxy")?;

    let conn_obj = ObjectPath::try_from(conn_path.as_str())?;
    let no_device = ObjectPath::from_static_str_unchecked("/");
    let no_specific = ObjectPath::from_static_str_unchecked("/");
    let _: (OwnedObjectPath,) = proxy
        .call("ActivateConnection", &(&conn_obj, &no_device, &no_specific))
        .await
        .context("Failed to activate VPN connection")?;

    Ok(())
}

pub async fn deactivate_vpn_by_uuid(conn: &Connection, uuid: &str) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, NM_SERVICE, NM_PATH, NM_INTERFACE)
        .await
        .context("Failed to create NM proxy")?;

    let active_paths: Vec<OwnedObjectPath> = proxy
        .get_property("ActiveConnections")
        .await
        .context("Failed to read ActiveConnections")?;

    for path in active_paths {
        let Ok(active) = zbus::Proxy::new(
            conn,
            NM_SERVICE,
            path.clone(),
            "org.freedesktop.NetworkManager.Connection.Active",
        )
        .await
        else {
            continue;
        };

        let active_uuid: String = match active.get_property("Uuid").await {
            Ok(value) => value,
            Err(_) => continue,
        };
        if active_uuid != uuid {
            continue;
        }

        let active_obj = ObjectPath::try_from(path.as_str())?;
        let _: () = proxy
            .call("DeactivateConnection", &(active_obj,))
            .await
            .context("Failed to deactivate VPN connection")?;
        return Ok(());
    }

    Ok(())
}

/// Refresh VPN connection states from NetworkManager.
pub async fn refresh_vpn_states(
    conn: &Connection,
    nm: &nmrs::NetworkManager,
    state: &Arc<StdMutex<NmState>>,
    refresh_lock: &tokio::sync::Mutex<()>,
) -> Result<()> {
    // Signal handling and action reconciliation can overlap. Serialize the
    // read-modify-publish cycle so an older D-Bus snapshot cannot overwrite a
    // newer one after a rapid VPN transition.
    let _refresh_guard = refresh_lock.lock().await;

    for _ in 0..3 {
        let revision = {
            let st = match state.lock() {
                Ok(g) => g,
                Err(e) => {
                    log::warn!("[nm] Mutex poisoned, recovering: {e}");
                    e.into_inner()
                }
            };
            st.vpn_revision
        };
        let profiles = get_vpn_profiles(conn, nm).await?;
        let active_vpns = get_active_vpn_connections(conn).await?;

        let mut new_connections = Vec::new();
        for profile in profiles {
            let wg_details = if profile.conn_type == "wireguard" {
                match get_wg_details(nm, &profile.uuid).await {
                    Some(details) => Some(details),
                    None => {
                        log::warn!("[nm] Failed to read WireGuard details for {}", profile.name);
                        None
                    }
                }
            } else {
                None
            };
            new_connections.push(VpnConnectionInfo {
                state: active_vpns
                    .get(&profile.uuid)
                    .cloned()
                    .unwrap_or(VpnState::Disconnected),
                path: profile.path,
                uuid: profile.uuid,
                name: profile.name,
                conn_type: profile.conn_type,
                service_type: profile.service_type,
                interface_name: profile.interface_name,
                generated: profile.generated,
                active_path: None,
                wg_details,
            });
        }

        let mut st = match state.lock() {
            Ok(g) => g,
            Err(e) => {
                log::warn!("[nm] Mutex poisoned, recovering: {e}");
                e.into_inner()
            }
        };
        if st.vpn_revision != revision {
            // An action changed the state while D-Bus reads were in flight.
            // Retry so the older snapshot cannot roll it back.
            continue;
        }
        st.vpn_connections = new_connections;
        st.vpn_revision = st.vpn_revision.wrapping_add(1);
        return Ok(());
    }

    log::debug!("[nm] VPN refresh superseded by a newer state change");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_nm_device_activated_to_connected() {
        assert_eq!(
            nmrs_vpn_state_to_plugin_state(&NmDeviceState::Activated, true),
            VpnState::Connected
        );
    }

    #[test]
    fn maps_nmrs_active_connection_other_codes() {
        assert_eq!(
            nmrs_vpn_state_to_plugin_state(&NmDeviceState::Other(1), true),
            VpnState::Connecting
        );
        assert_eq!(
            nmrs_vpn_state_to_plugin_state(&NmDeviceState::Other(2), true),
            VpnState::Connected
        );
        assert_eq!(
            nmrs_vpn_state_to_plugin_state(&NmDeviceState::Other(3), true),
            VpnState::Disconnecting
        );
        assert_eq!(
            nmrs_vpn_state_to_plugin_state(&NmDeviceState::Other(4), false),
            VpnState::Disconnected
        );
    }

    #[test]
    fn active_flag_keeps_state_connected_when_nmrs_state_is_unhelpful() {
        assert_eq!(
            nmrs_vpn_state_to_plugin_state(&NmDeviceState::Disconnected, true),
            VpnState::Connected
        );
    }

    #[test]
    fn maps_vpn_connection_state_codes() {
        assert_eq!(VpnState::from_vpn_state(2), VpnState::Connecting);
        assert_eq!(VpnState::from_vpn_state(5), VpnState::Connected);
        assert_eq!(VpnState::from_vpn_state(6), VpnState::Disconnected);
        assert_eq!(VpnState::from_vpn_state(7), VpnState::Disconnected);
    }

    #[test]
    fn detects_openvpn_import_type() {
        assert_eq!(
            detect_import_type("/home/user/vpn/office.ovpn").ok(),
            Some(VpnImportType::OpenVpn)
        );
        assert_eq!(
            detect_import_type("/home/user/UPPER.OVPN").ok(),
            Some(VpnImportType::OpenVpn)
        );
    }

    #[test]
    fn detects_wireguard_import_type() {
        assert_eq!(
            detect_import_type("/home/user/wg/demo.conf").ok(),
            Some(VpnImportType::WireGuard)
        );
        assert_eq!(
            detect_import_type("tunnel.CONF").ok(),
            Some(VpnImportType::WireGuard)
        );
    }

    #[test]
    fn rejects_unknown_import_extensions() {
        assert!(detect_import_type("/tmp/config.txt").is_err());
        assert!(detect_import_type("/tmp/noextension").is_err());
    }

    // -- WireGuard profile settings --

    use std::collections::HashMap;

    use zbus::zvariant::{OwnedValue, Value};

    fn raw_with(
        sections: &[(&str, &[(&str, &str)])],
        peers: Option<Vec<HashMap<String, OwnedValue>>>,
    ) -> HashMap<String, HashMap<String, OwnedValue>> {
        let mut raw: HashMap<String, HashMap<String, OwnedValue>> = HashMap::new();
        for (section, entries) in sections {
            let sec = raw.entry((*section).to_string()).or_default();
            for (key, val) in *entries {
                sec.insert(
                    (*key).to_string(),
                    Value::from(*val)
                        .try_into()
                        .expect("str is a valid OwnedValue"),
                );
            }
        }
        if let Some(peers) = peers {
            raw.entry("wireguard".to_string())
                .or_default()
                .insert(
                    "peers".to_string(),
                    Value::from(peers)
                        .try_into()
                        .expect("peers are a valid OwnedValue"),
                );
        }
        raw
    }

    fn wg_peer(endpoint: &str, allowed: Vec<&str>, keepalive: u32) -> HashMap<String, OwnedValue> {
        let mut peer: HashMap<String, OwnedValue> = HashMap::new();
        peer.insert(
            "public-key".to_string(),
            Value::from("PUBKEY").try_into().expect("test fixture is valid"),
        );
        peer.insert(
            "endpoint".to_string(),
            Value::from(endpoint).try_into().expect("test fixture is valid"),
        );
        peer.insert(
            "allowed-ips".to_string(),
            Value::from(allowed).try_into().expect("test fixture is valid"),
        );
        peer.insert(
            "persistent-keepalive".to_string(),
            Value::from(keepalive).try_into().expect("test fixture is valid"),
        );
        peer
    }

    #[test]
    fn parses_ipv4_helpers() {
        assert_eq!(parse_ipv4_to_u32("10.99.99.2"), Some(0x0263630a));
        assert_eq!(parse_ipv4_to_u32("not-an-ip"), None);
        assert_eq!(parse_cidr_address("10.99.99.2/32"), Some((0x0263630a, 32)));
        assert_eq!(parse_cidr_address("10.99.99.2"), None);
        assert_eq!(parse_cidr_address("10.99.99.2/99"), None);
        assert_eq!(
            parse_dns_list("1.1.1.1 8.8.8.8,9.9.9.9"),
            vec![0x01010101, 0x08080808, 0x09090909]
        );
        assert_eq!(ipv4_u32_to_string(0x0263630a), "10.99.99.2");
    }

    #[test]
    fn extract_wg_details_reads_all_sections() {
        let mut raw = raw_with(&[], Some(vec![wg_peer("192.0.2.1:51820", vec!["10.99.99.0/24"], 25)]));
        // NM delivers typed values, not strings: inject them properly.
        raw.entry("connection".to_string())
            .or_default()
            .insert(
                "autoconnect".to_string(),
                Value::from(true).try_into().expect("test fixture is valid"),
            );
        raw.entry("wireguard".to_string())
            .or_default()
            .insert(
                "mtu".to_string(),
                Value::from(1420u32).try_into().expect("test fixture is valid"),
            );
        let ipv4 = raw.entry("ipv4".to_string()).or_default();
        ipv4.insert(
            "addresses".to_string(),
            Value::from(vec![vec![0x0263630au32, 32u32, 0u32]])
                .try_into()
                .expect("test fixture is valid"),
        );
        ipv4.insert(
            "dns".to_string(),
            Value::from(vec![0x01010101u32, 0x08080808u32])
                .try_into()
                .expect("test fixture is valid"),
        );

        let details = extract_wg_details(&raw);
        assert_eq!(details.autoconnect, Some(true));
        assert_eq!(details.address.as_deref(), Some("10.99.99.2/32"));
        assert_eq!(details.dns.as_deref(), Some("1.1.1.1 8.8.8.8"));
        assert_eq!(details.mtu, Some(1420));
        assert_eq!(details.endpoint.as_deref(), Some("192.0.2.1:51820"));
        assert_eq!(details.allowed_ips.as_deref(), Some("10.99.99.0/24"));
        assert_eq!(details.keepalive, Some(25));
    }

    #[test]
    fn extract_wg_details_tolerates_missing_sections() {
        // Missing sections stay None; autoconnect follows the NM default (on).
        let details = extract_wg_details(&HashMap::new());
        assert_eq!(details.autoconnect, Some(true));
        assert_eq!(details.address, None);
        assert_eq!(details.endpoint, None);
    }

    #[test]
    fn parse_wg_settings_update_reads_known_keys() {
        let update = parse_wg_settings_update(&serde_json::json!({
            "autoconnect": true,
            "address": "10.0.0.2/24",
            "dns": "1.1.1.1",
            "mtu": 1420,
            "endpoint": "vpn.example.com:51820",
            "allowed_ips": "10.0.0.0/24",
            "keepalive": 25
        }));
        assert_eq!(update.autoconnect, Some(true));
        assert_eq!(update.address.as_deref(), Some("10.0.0.2/24"));
        assert_eq!(update.dns.as_deref(), Some("1.1.1.1"));
        assert_eq!(update.mtu, Some(1420));
        assert_eq!(update.endpoint.as_deref(), Some("vpn.example.com:51820"));
        assert_eq!(update.allowed_ips.as_deref(), Some("10.0.0.0/24"));
        assert_eq!(update.keepalive, Some(25));

        let empty = parse_wg_settings_update(&serde_json::json!({}));
        assert_eq!(empty, WgSettingsUpdate::default());
    }

    #[test]
    fn build_wg_settings_overlay_sets_ipv4_and_peer() {
        let existing = raw_with(
            &[],
            Some(vec![wg_peer("192.0.2.1:51820", vec!["10.99.99.0/24"], 0)]),
        );
        let update = WgSettingsUpdate {
            address: Some("10.99.99.2/32".to_string()),
            dns: Some("1.1.1.1".to_string()),
            mtu: Some(1380),
            endpoint: Some("vpn.example.com:51820".to_string()),
            allowed_ips: Some("10.0.0.0/24, 192.168.1.0/24".to_string()),
            keepalive: Some(25),
            ..Default::default()
        };
        let overlay = build_wg_settings_overlay(&existing, &update).expect("valid update");

        let ipv4 = &overlay["ipv4"];
        let addresses = Vec::<Vec<u32>>::try_from(ipv4["addresses"].clone()).expect("test fixture is valid");
        assert_eq!(addresses, vec![vec![0x0263630a, 32, 0]]);
        let dns = Vec::<u32>::try_from(ipv4["dns"].clone()).expect("test fixture is valid");
        assert_eq!(dns, vec![0x01010101]);

        let peers = Vec::<HashMap<String, OwnedValue>>::try_from(
            overlay["wireguard"]["peers"].clone(),
        )
        .expect("test fixture is valid");
        assert_eq!(peers.len(), 1);
        assert_eq!(
            String::try_from(peers[0]["endpoint"].clone()).expect("test fixture is valid"),
            "vpn.example.com:51820"
        );
        // Existing peer keys beyond the update survive.
        assert_eq!(String::try_from(peers[0]["public-key"].clone()).expect("test fixture is valid"), "PUBKEY");
        let ips = Vec::<String>::try_from(peers[0]["allowed-ips"].clone()).expect("test fixture is valid");
        assert_eq!(ips, vec!["10.0.0.0/24", "192.168.1.0/24"]);
        let wireguard_section = &overlay["wireguard"];
        assert_eq!(
            u32::try_from(wireguard_section["mtu"].clone()).expect("test fixture is valid"),
            1380
        );
        assert_eq!(u32::try_from(peers[0]["persistent-keepalive"].clone()).expect("test fixture is valid"), 25);
    }

    #[test]
    fn build_wg_settings_overlay_rejects_bad_address() {
        let update = WgSettingsUpdate {
            address: Some("not-an-ip".to_string()),
            ..Default::default()
        };
        assert!(build_wg_settings_overlay(&HashMap::new(), &update).is_err());
    }
}

#[cfg(test)]
#[path = "vpn_refresh_tests.rs"]
mod vpn_refresh_tests;
