//! BlueZ D-Bus constants, property helpers, and operations.

use std::collections::HashMap;

use anyhow::{Context, Result};
use log::info;
use zbus::Connection;
use zbus::zvariant::OwnedValue;

use waft_protocol::entity::bluetooth::ConnectionState;

use crate::state::{AdapterState, DeviceState, State};

pub const BLUEZ_DEST: &str = "org.bluez";
pub const IFACE_ADAPTER1: &str = "org.bluez.Adapter1";
pub const IFACE_DEVICE1: &str = "org.bluez.Device1";
pub(crate) const IFACE_BATTERY1: &str = "org.bluez.Battery1";
pub const IFACE_PROPERTIES: &str = "org.freedesktop.DBus.Properties";
pub const IFACE_OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

// ---------------------------------------------------------------------------
// Property extraction
// ---------------------------------------------------------------------------

pub fn extract_prop<T: TryFrom<OwnedValue>>(
    props: &HashMap<String, OwnedValue>,
    key: &str,
    default: T,
) -> T {
    props
        .get(key)
        .and_then(|v| T::try_from(v.clone()).ok())
        .unwrap_or(default)
}

pub fn extract_prop_or(
    props: &HashMap<String, OwnedValue>,
    keys: &[&str],
    default: String,
) -> String {
    for key in keys {
        if let Some(v) = props.get(*key)
            && let Ok(s) = String::try_from(v.clone())
            && !s.is_empty()
        {
            return s;
        }
    }
    default
}

pub(crate) fn battery_level(props: &HashMap<String, OwnedValue>) -> Option<u8> {
    props
        .get("Percentage")
        .and_then(|v| u8::try_from(v.clone()).ok())
        .filter(|&level| level <= 100)
}

/// Parse device properties into a DeviceState.
pub fn parse_device_props(
    path_str: String,
    device_props: &HashMap<String, OwnedValue>,
) -> DeviceState {
    let name = extract_prop_or(
        device_props,
        &["Alias", "Name"],
        "Unknown Device".to_string(),
    );
    let icon = extract_prop(device_props, "Icon", "bluetooth-symbolic".to_string());
    let connected_bool = extract_prop(device_props, "Connected", false);
    let connection_state = if connected_bool {
        ConnectionState::Connected
    } else {
        ConnectionState::Disconnected
    };
    let battery_percentage = battery_level(device_props);
    let paired = extract_prop(device_props, "Paired", false);
    let trusted = extract_prop(device_props, "Trusted", false);
    let rssi: Option<i16> = device_props
        .get("RSSI")
        .and_then(|v| i16::try_from(v.clone()).ok());

    DeviceState {
        path: path_str,
        name,
        icon,
        connection_state,
        battery_percentage,
        paired,
        trusted,
        rssi,
    }
}

// ---------------------------------------------------------------------------
// D-Bus operations
// ---------------------------------------------------------------------------

pub type ManagedObjects =
    HashMap<zbus::zvariant::OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

pub async fn get_managed_objects(conn: &Connection) -> Result<ManagedObjects> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, "/", IFACE_OBJECT_MANAGER)
        .await
        .context("Failed to create ObjectManager proxy")?;

    let (objects,): (ManagedObjects,) = proxy
        .call("GetManagedObjects", &())
        .await
        .context("Failed to call GetManagedObjects")?;

    Ok(objects)
}

pub async fn load_state(conn: &Connection) -> Result<State> {
    let objects = get_managed_objects(conn).await?;
    Ok(state_from_objects(&objects))
}

pub(crate) fn parse_adapter_props(
    path: String,
    props: &HashMap<String, OwnedValue>,
) -> AdapterState {
    AdapterState {
        path,
        name: extract_prop_or(props, &["Alias", "Name"], "Bluetooth".to_string()),
        powered: extract_prop(props, "Powered", false),
        discoverable: extract_prop(props, "Discoverable", false),
        discovering: extract_prop(props, "Discovering", false),
        devices: Vec::new(),
    }
}

pub(crate) fn device_parent(path: &str) -> Option<&str> {
    path.rsplit_once('/').map(|(parent, _)| parent)
}

pub(crate) fn state_from_objects(objects: &ManagedObjects) -> State {
    let mut adapters: Vec<AdapterState> = Vec::new();

    // First pass: find all adapters
    for (path, interfaces) in objects {
        if let Some(adapter_props) = interfaces.get(IFACE_ADAPTER1) {
            adapters.push(parse_adapter_props(path.to_string(), adapter_props));
        }
    }

    // Sort adapters by path for stable ordering
    adapters.sort_by(|a, b| a.path.cmp(&b.path));

    // Second pass: find all devices for each adapter
    for adapter in &mut adapters {
        let mut devices: Vec<DeviceState> = Vec::new();

        for (path, interfaces) in objects {
            if device_parent(path.as_str()) != Some(adapter.path.as_str()) {
                continue;
            }

            if let Some(device_props) = interfaces.get(IFACE_DEVICE1) {
                let mut device = parse_device_props(path.to_string(), device_props);
                if let Some(battery) = interfaces.get(IFACE_BATTERY1) {
                    device.battery_percentage = battery_level(battery);
                }
                devices.push(device);
            }
        }

        // Sort devices by name
        devices.sort_by_key(|a| a.name.to_lowercase());
        adapter.devices = devices;
    }

    State { adapters }
}

pub async fn set_powered(conn: &Connection, adapter_path: &str, powered: bool) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, adapter_path, IFACE_PROPERTIES)
        .await
        .context("Failed to create Properties proxy")?;

    let v = zbus::zvariant::Value::from(powered);
    let _: () = proxy
        .call("Set", &(IFACE_ADAPTER1, "Powered", v))
        .await
        .context("Failed to set Powered property")?;

    info!("[bluetooth] Set adapter {adapter_path} powered: {powered}");

    Ok(())
}

pub async fn set_discoverable(
    conn: &Connection,
    adapter_path: &str,
    discoverable: bool,
) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, adapter_path, IFACE_PROPERTIES)
        .await
        .context("Failed to create Properties proxy")?;

    let v = zbus::zvariant::Value::from(discoverable);
    let _: () = proxy
        .call("Set", &(IFACE_ADAPTER1, "Discoverable", v))
        .await
        .context("Failed to set Discoverable property")?;

    info!("[bluetooth] Set adapter {adapter_path} discoverable: {discoverable}");

    Ok(())
}

pub async fn set_adapter_alias(conn: &Connection, adapter_path: &str, alias: &str) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, adapter_path, IFACE_PROPERTIES)
        .await
        .context("Failed to create Properties proxy")?;

    let v = zbus::zvariant::Value::from(alias);
    let _: () = proxy
        .call("Set", &(IFACE_ADAPTER1, "Alias", v))
        .await
        .context("Failed to set Alias property")?;

    info!("[bluetooth] Set adapter {adapter_path} alias: {alias}");

    Ok(())
}

pub async fn start_discovery(conn: &Connection, adapter_path: &str) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, adapter_path, IFACE_ADAPTER1)
        .await
        .context("Failed to create Adapter1 proxy")?;

    let _: () = proxy
        .call("StartDiscovery", &())
        .await
        .context("Failed to start discovery")?;

    info!("[bluetooth] Started discovery on {adapter_path}");

    Ok(())
}

pub async fn stop_discovery(conn: &Connection, adapter_path: &str) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, adapter_path, IFACE_ADAPTER1)
        .await
        .context("Failed to create Adapter1 proxy")?;

    let _: () = proxy
        .call("StopDiscovery", &())
        .await
        .context("Failed to stop discovery")?;

    info!("[bluetooth] Stopped discovery on {adapter_path}");

    Ok(())
}

pub async fn pair_device(conn: &Connection, device_path: &str) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, device_path, IFACE_DEVICE1)
        .await
        .context("Failed to create Device1 proxy")?;

    let _: () = proxy
        .call("Pair", &())
        .await
        .context("Failed to pair device")?;

    info!("[bluetooth] Paired device {device_path}");

    Ok(())
}

pub async fn remove_device(conn: &Connection, adapter_path: &str, device_path: &str) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, adapter_path, IFACE_ADAPTER1)
        .await
        .context("Failed to create Adapter1 proxy")?;

    let device_obj_path =
        zbus::zvariant::ObjectPath::try_from(device_path).context("Invalid device object path")?;
    let _: () = proxy
        .call("RemoveDevice", &(device_obj_path,))
        .await
        .context("Failed to remove device")?;

    info!("[bluetooth] Removed device {device_path} from adapter {adapter_path}");

    Ok(())
}

pub async fn connect_device(conn: &Connection, device_path: &str) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, device_path, IFACE_DEVICE1)
        .await
        .context("Failed to create Device1 proxy")?;

    let _: () = proxy
        .call("Connect", &())
        .await
        .context("Failed to connect to device")?;

    Ok(())
}

pub async fn disconnect_device(conn: &Connection, device_path: &str) -> Result<()> {
    let proxy = zbus::Proxy::new(conn, BLUEZ_DEST, device_path, IFACE_DEVICE1)
        .await
        .context("Failed to create Device1 proxy")?;

    let _: () = proxy
        .call("Disconnect", &())
        .await
        .context("Failed to disconnect from device")?;

    Ok(())
}
