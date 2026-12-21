//! Regression: an active WireGuard connection must report Connected even
//! though WireGuard actives carry no org.freedesktop.NetworkManager.VPN.Connection
//! interface. Guards the fix for the "VPN toggle shows active WireGuard as
//! disabled" live regression.

use super::get_active_vpn_connections_on;
use std::collections::HashMap;
use std::time::Duration;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Str};

const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const ACTIVE_CONNECTION_PATH: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";

struct NmManager;

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl NmManager {
    #[zbus(property)]
    async fn active_connections(&self) -> Vec<OwnedObjectPath> {
        vec![OwnedObjectPath::try_from(ACTIVE_CONNECTION_PATH).expect("active connection path")]
    }
}

struct WireGuardActiveConnection;

#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl WireGuardActiveConnection {
    #[zbus(property, name = "Type")]
    async fn connection_type(&self) -> String {
        "wireguard".to_string()
    }

    #[zbus(property)]
    async fn uuid(&self) -> String {
        "uuid-wg-fixture".to_string()
    }

    #[zbus(property)]
    async fn state(&self) -> u32 {
        // NM_ACTIVE_CONNECTION_STATE_ACTIVATED
        2
    }

    // Deliberately no org.freedesktop.NetworkManager.VPN.Connection interface:
    // WireGuard actives do not implement it, and the fallback must derive the
    // state from the generic ActiveConnection.State instead.
}

#[tokio::test]
async fn active_wireguard_without_vpn_connection_interface_reports_connected() {
    let bus = waft_test_harness::TestBus::start().await;
    let _server = zbus::connection::Builder::address(bus.address.as_str())
        .expect("bus address")
        .name("org.freedesktop.NetworkManager")
        .expect("claim NM name")
        .serve_at(NM_PATH, NmManager)
        .expect("serve manager")
        .serve_at(ACTIVE_CONNECTION_PATH, WireGuardActiveConnection)
        .expect("serve active connection")
        .build()
        .await
        .expect("fixture bus");

    let client = zbus::connection::Builder::address(bus.address.as_str())
        .expect("bus address")
        .build()
        .await
        .expect("client connection");

    // The read resolves properties through several round-trips; give the
    // fixture a moment in case of slow bus startup.
    let mut states = HashMap::new();
    for _ in 0..20 {
        match get_active_vpn_connections_on(&client).await {
            Ok(found) => {
                states = found;
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }

    assert_eq!(
        states.get("uuid-wg-fixture"),
        Some(&super::VpnState::Connected),
        "active WireGuard connection must map to Connected via ActiveConnection.State fallback"
    );
    assert_eq!(super::active_nm_netbird(&client).await.expect("active wireguard without vpn connection interface reports connected"), None);
    bus.stop().await;
}

const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings/1";

struct ActiveVpn(u32);

#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl ActiveVpn {
    #[zbus(property, name = "Type")]
    fn connection_type(&self) -> &str {
        "vpn"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "Custom VPN name"
    }

    #[zbus(property)]
    fn connection(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(SETTINGS_PATH).expect("connection")
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.0
    }
}

struct VpnSettings(Option<&'static str>);

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl VpnSettings {
    fn get_settings(&self) -> HashMap<String, HashMap<String, OwnedValue>> {
        let properties = self.0.map(|service| {
            (
                "service-type".to_owned(),
                OwnedValue::from(Str::from(service)),
            )
        });
        HashMap::from([("vpn".to_owned(), properties.into_iter().collect())])
    }
}

#[tokio::test]
async fn controller_check_uses_active_vpn_service_type_and_fails_closed() {
    for (state, service, expected) in [
        (
            1, // Activating
            Some(crate::netbird::NM_NETBIRD_SERVICE),
            Ok(Some("Custom VPN name")),
        ),
        (
            2, // Activated
            Some(crate::netbird::NM_NETBIRD_SERVICE),
            Ok(Some("Custom VPN name")),
        ),
        (2, Some("org.freedesktop.NetworkManager.openvpn"), Ok(None)),
        (2, None, Err(())),
    ] {
        let bus = waft_test_harness::TestBus::start().await;
        let _server = zbus::connection::Builder::address(bus.address.as_str())
            .expect("controller check uses active vpn service type and fails closed")
            .name("org.freedesktop.NetworkManager")
            .expect("controller check uses active vpn service type and fails closed")
            .serve_at(NM_PATH, NmManager)
            .expect("controller check uses active vpn service type and fails closed")
            .serve_at(ACTIVE_CONNECTION_PATH, ActiveVpn(state))
            .expect("controller check uses active vpn service type and fails closed")
            .serve_at(SETTINGS_PATH, VpnSettings(service))
            .expect("controller check uses active vpn service type and fails closed")
            .build()
            .await
            .expect("controller check uses active vpn service type and fails closed");
        let client = zbus::connection::Builder::address(bus.address.as_str())
            .expect("controller check uses active vpn service type and fails closed")
            .build()
            .await
            .expect("controller check uses active vpn service type and fails closed");
        let result = super::active_nm_netbird(&client).await;
        assert_eq!(
            result.as_ref().map(|name| name.as_deref()).map_err(|_| ()),
            expected,
            "{result:?}"
        );
        bus.stop().await;
    }
}
