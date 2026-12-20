use serde::{Deserialize, Serialize};

/// Entity type identifier for network adapters.
pub const ADAPTER_ENTITY_TYPE: &str = "network-adapter";

/// Entity type identifier for WiFi networks (nested under wifi adapter).
pub const WIFI_NETWORK_ENTITY_TYPE: &str = "wifi-network";

/// Entity type identifier for Ethernet connections (nested under ethernet adapter).
pub const ETHERNET_CONNECTION_ENTITY_TYPE: &str = "ethernet-connection";

/// Entity type identifier for VPN connections.
pub const VPN_ENTITY_TYPE: &str = "vpn";

/// Entity type identifier for the VPN manager singleton (import/remove profiles).
pub const VPN_MANAGER_ENTITY_TYPE: &str = "vpn-manager";

/// Entity type identifier for tethering connections (nested under tethering adapter).
pub const TETHERING_CONNECTION_ENTITY_TYPE: &str = "tethering-connection";

/// Entity type identifier for the aggregate airplane-mode radio state.
pub const AIRPLANE_MODE_ENTITY_TYPE: &str = "airplane-mode";

/// Software and hardware state of a single radio (Wi-Fi, WWAN, Bluetooth).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RadioState {
    /// Software-enabled: the radio can be turned on via software.
    pub enabled: bool,
    /// Hardware-enabled: rfkill is not blocking the radio.
    pub hardware_enabled: bool,
    /// Whether a controllable instance of this radio exists on the host.
    pub present: bool,
}

/// Aggregate airplane-mode state across all radios.
///
/// `enabled` mirrors the aggregate definition: every radio with
/// `present = true` is software-disabled. Radios with `present = false`
/// do not exist on the host and do not participate in the aggregate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AirplaneMode {
    /// Every present radio is software-disabled.
    pub enabled: bool,
    /// Any present radio is blocked by a hardware kill switch.
    pub any_hardware_killed: bool,
    pub wifi: RadioState,
    pub wwan: RadioState,
    pub bluetooth: RadioState,
}

/// A network adapter (wired or wireless).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkAdapter {
    pub name: String,
    pub enabled: bool,
    pub connected: bool,
    pub scanning: bool,
    pub ip: Option<IpInfo>,
    pub public_ip: Option<String>,
    pub kind: AdapterKind,
}

/// IP address information for a connected adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpInfo {
    pub address: String,
    pub prefix: u8,
    pub gateway: Option<String>,
}

/// The type of network adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdapterKind {
    Wired,
    Wireless,
    Tethering,
}

/// WiFi network security type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SecurityType {
    #[default]
    Open,
    Wep,
    Wpa,
    Wpa2,
    Wpa3,
    Enterprise,
}

/// Whether a connection is metered (data-capped).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MeteredState {
    Unknown,
    Yes,
    No,
    GuessYes,
    GuessNo,
}

/// IP address configuration method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpMethod {
    Auto,
    Manual,
    LinkLocal,
    Disabled,
}

/// A WiFi network (child entity of wireless adapter).
///
/// URN: `networkmanager/network-adapter/{adapter}/wifi-network/{ssid}`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WiFiNetwork {
    pub ssid: String,
    pub strength: u8,
    pub secure: bool,
    pub known: bool,
    pub connected: bool,
    #[serde(default)]
    pub security_type: SecurityType,
    #[serde(default)]
    pub connecting: bool,
    #[serde(default)]
    pub autoconnect: Option<bool>,
    #[serde(default)]
    pub metered: Option<MeteredState>,
    #[serde(default)]
    pub dns_servers: Option<Vec<String>>,
    #[serde(default)]
    pub ip_method: Option<IpMethod>,
}

impl WiFiNetwork {
    /// Entity type identifier for WiFi networks.
    pub const ENTITY_TYPE: &str = WIFI_NETWORK_ENTITY_TYPE;
}

/// An Ethernet connection profile (child entity of ethernet adapter).
///
/// URN: `networkmanager/network-adapter/{adapter}/ethernet-connection/{uuid}`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EthernetConnection {
    pub name: String,
    pub uuid: String,
    pub active: bool,
}

impl EthernetConnection {
    /// Entity type identifier for Ethernet connections.
    pub const ENTITY_TYPE: &str = ETHERNET_CONNECTION_ENTITY_TYPE;
}

/// A VPN connection.
///
/// WireGuard-only profile settings are optional fields; they are omitted for
/// other VPN technologies and populated from the NM profile for wireguard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vpn {
    pub name: String,
    pub state: VpnState,
    #[serde(default)]
    pub vpn_type: VpnType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netbird: Option<NetBirdVpn>,
    /// Autoconnect this profile when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autoconnect: Option<bool>,
    /// Tunnel address in CIDR form, e.g. "10.99.99.2/32" (first address).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wg_address: Option<String>,
    /// DNS servers, whitespace separated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wg_dns: Option<String>,
    /// Interface MTU (0 = automatic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wg_mtu: Option<u32>,
    /// First peer endpoint, "host:port".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wg_endpoint: Option<String>,
    /// First peer allowed IPs, comma separated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wg_allowed_ips: Option<String>,
    /// First peer persistent keepalive interval in seconds (0 = off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wg_keepalive: Option<u32>,
}

/// NetBird-specific settings and operations supported for this profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetBirdVpn {
    /// None means the daemon did not expose settings for this profile.
    pub management_url: Option<String>,
    pub settings_editable: bool,
    pub profile_mutable: bool,
    /// Waft is supervising a sign-in for this profile that can be cancelled.
    #[serde(default)]
    pub sign_in_pending: bool,
    /// Human-readable reason why a connection action cannot be offered.
    pub unavailable_reason: Option<String>,
}

/// VPN technology type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VpnType {
    #[default]
    Vpn,
    Wireguard,
}

/// VPN connection state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VpnState {
    Disconnected,
    Connecting,
    Connected,
    Disconnecting,
}

/// VPN profile management singleton.
///
/// URN: `networkmanager/vpn-manager/host`. Hosts the `import` and `remove`
/// actions; `profile_count` mirrors the number of saved VPN profiles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VpnManager {
    pub profile_count: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub netbird_add: bool,
}

/// A tethering connection profile (child entity of tethering adapter).
///
/// URN: `networkmanager/network-adapter/tethering/tethering-connection/{uuid}`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TetheringConnection {
    pub name: String,
    pub uuid: String,
    pub active: bool,
}

impl TetheringConnection {
    /// Entity type identifier for tethering connections.
    pub const ENTITY_TYPE: &str = TETHERING_CONNECTION_ENTITY_TYPE;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_roundtrip_wired() {
        let adapter = NetworkAdapter {
            name: "enp0s31f6".to_string(),
            enabled: true,
            connected: true,
            scanning: false,
            ip: Some(IpInfo {
                address: "192.168.1.100".to_string(),
                prefix: 24,
                gateway: Some("192.168.1.1".to_string()),
            }),
            public_ip: Some("203.0.113.42".to_string()),
            kind: AdapterKind::Wired,
        };
        let json = serde_json::to_value(&adapter).expect("expected value");
        let decoded: NetworkAdapter = serde_json::from_value(json).expect("expected value");
        assert_eq!(adapter, decoded);
    }

    #[test]
    fn serde_roundtrip_wireless() {
        let adapter = NetworkAdapter {
            name: "wlan0".to_string(),
            enabled: true,
            connected: false,
            scanning: false,
            ip: None,
            public_ip: None,
            kind: AdapterKind::Wireless,
        };
        let json = serde_json::to_value(&adapter).expect("expected value");
        let decoded: NetworkAdapter = serde_json::from_value(json).expect("expected value");
        assert_eq!(adapter, decoded);
    }

    #[test]
    fn serde_roundtrip_wifi_network() {
        let network = WiFiNetwork {
            ssid: "MyWiFi".to_string(),
            strength: 75,
            secure: true,
            known: true,
            connected: false,
            security_type: SecurityType::Wpa2,
            connecting: false,
            autoconnect: None,
            metered: None,
            dns_servers: None,
            ip_method: None,
        };
        let json = serde_json::to_value(&network).expect("expected value");
        let decoded: WiFiNetwork = serde_json::from_value(json).expect("expected value");
        assert_eq!(network, decoded);
    }

    #[test]
    fn serde_roundtrip_wifi_network_with_settings() {
        let network = WiFiNetwork {
            ssid: "SettingsNet".to_string(),
            strength: 90,
            secure: true,
            known: true,
            connected: true,
            security_type: SecurityType::Wpa3,
            connecting: false,
            autoconnect: Some(true),
            metered: Some(MeteredState::No),
            dns_servers: Some(vec!["8.8.8.8".to_string(), "8.8.4.4".to_string()]),
            ip_method: Some(IpMethod::Auto),
        };
        let json = serde_json::to_value(&network).expect("expected value");
        let decoded: WiFiNetwork = serde_json::from_value(json).expect("expected value");
        assert_eq!(network, decoded);
    }

    #[test]
    fn serde_wifi_network_backward_compat() {
        let json = serde_json::json!({
            "ssid": "OldNetwork",
            "strength": 60,
            "secure": true,
            "known": false,
            "connected": false
        });
        let decoded: WiFiNetwork = serde_json::from_value(json).expect("expected value");
        assert_eq!(decoded.security_type, SecurityType::Open);
        assert!(!decoded.connecting);
        assert_eq!(decoded.autoconnect, None);
        assert_eq!(decoded.metered, None);
        assert_eq!(decoded.dns_servers, None);
        assert_eq!(decoded.ip_method, None);
    }

    #[test]
    fn serde_roundtrip_security_types() {
        let types = [
            SecurityType::Open,
            SecurityType::Wep,
            SecurityType::Wpa,
            SecurityType::Wpa2,
            SecurityType::Wpa3,
            SecurityType::Enterprise,
        ];
        for st in types {
            let json = serde_json::to_value(st).expect("expected value");
            let decoded: SecurityType = serde_json::from_value(json).expect("expected value");
            assert_eq!(st, decoded);
        }
    }

    #[test]
    fn serde_wifi_network_connecting() {
        let network = WiFiNetwork {
            ssid: "ConnectingNet".to_string(),
            strength: 80,
            secure: true,
            known: false,
            connected: false,
            security_type: SecurityType::Wpa3,
            connecting: true,
            autoconnect: None,
            metered: None,
            dns_servers: None,
            ip_method: None,
        };
        let json = serde_json::to_value(&network).expect("expected value");
        let decoded: WiFiNetwork = serde_json::from_value(json).expect("expected value");
        assert_eq!(network, decoded);
        assert!(decoded.connecting);
    }

    #[test]
    fn serde_roundtrip_ethernet_connection() {
        let connection = EthernetConnection {
            name: "Home".to_string(),
            uuid: "abc-123".to_string(),
            active: true,
        };
        let json = serde_json::to_value(&connection).expect("expected value");
        let decoded: EthernetConnection = serde_json::from_value(json).expect("expected value");
        assert_eq!(connection, decoded);
    }

    #[test]
    fn serde_roundtrip_vpn() {
        let vpn = Vpn {
            name: "Work VPN".to_string(),
            state: VpnState::Connected,
            vpn_type: VpnType::Vpn,
            netbird: None,
            autoconnect: None,
            wg_address: None,
            wg_dns: None,
            wg_mtu: None,
            wg_endpoint: None,
            wg_allowed_ips: None,
            wg_keepalive: None,
        };
        let json = serde_json::to_value(&vpn).expect("expected value");
        let decoded: Vpn = serde_json::from_value(json).expect("expected value");
        assert_eq!(vpn, decoded);
    }

    #[test]
    fn serde_roundtrip_vpn_wireguard() {
        let vpn = Vpn {
            name: "WG Tunnel".to_string(),
            state: VpnState::Disconnected,
            vpn_type: VpnType::Wireguard,
            netbird: None,
            autoconnect: Some(true),
            wg_address: Some("10.99.99.2/32".to_string()),
            wg_dns: Some("10.99.99.1".to_string()),
            wg_mtu: Some(1420),
            wg_endpoint: Some("192.0.2.1:51820".to_string()),
            wg_allowed_ips: Some("10.99.99.0/24".to_string()),
            wg_keepalive: Some(25),
        };
        let json = serde_json::to_value(&vpn).expect("expected value");
        let decoded: Vpn = serde_json::from_value(json).expect("expected value");
        assert_eq!(vpn, decoded);
    }

    #[test]
    fn serde_vpn_missing_type_defaults_to_vpn() {
        let json = serde_json::json!({
            "name": "Legacy VPN",
            "state": "Connected"
        });
        let decoded: Vpn = serde_json::from_value(json).expect("expected value");
        assert_eq!(decoded.vpn_type, VpnType::Vpn);
    }

    #[test]
    fn serde_roundtrip_tethering_adapter() {
        let adapter = NetworkAdapter {
            name: "tethering".to_string(),
            enabled: true,
            connected: true,
            scanning: false,
            ip: None,
            public_ip: None,
            kind: AdapterKind::Tethering,
        };
        let json = serde_json::to_value(&adapter).expect("expected value");
        let decoded: NetworkAdapter = serde_json::from_value(json).expect("expected value");
        assert_eq!(adapter, decoded);
    }

    #[test]
    fn serde_roundtrip_tethering_connection() {
        let conn = TetheringConnection {
            name: "Nokia 3310 Network".to_string(),
            uuid: "abc-123-def".to_string(),
            active: false,
        };
        let json = serde_json::to_value(&conn).expect("expected value");
        let decoded: TetheringConnection = serde_json::from_value(json).expect("expected value");
        assert_eq!(conn, decoded);
    }

    #[test]
    fn serde_roundtrip_vpn_states() {
        let states = [
            VpnState::Disconnected,
            VpnState::Connecting,
            VpnState::Connected,
            VpnState::Disconnecting,
        ];
        for state in states {
            let json = serde_json::to_value(state).expect("expected value");
            let decoded: VpnState = serde_json::from_value(json).expect("expected value");
            assert_eq!(state, decoded);
        }
    }

    #[test]
    fn serde_roundtrip_metered_state() {
        let states = [
            MeteredState::Unknown,
            MeteredState::Yes,
            MeteredState::No,
            MeteredState::GuessYes,
            MeteredState::GuessNo,
        ];
        for state in states {
            let json = serde_json::to_value(state).expect("expected value");
            let decoded: MeteredState = serde_json::from_value(json).expect("expected value");
            assert_eq!(state, decoded);
        }
    }

    #[test]
    fn serde_roundtrip_ip_method() {
        let methods = [
            IpMethod::Auto,
            IpMethod::Manual,
            IpMethod::LinkLocal,
            IpMethod::Disabled,
        ];
        for method in methods {
            let json = serde_json::to_value(method).expect("expected value");
            let decoded: IpMethod = serde_json::from_value(json).expect("expected value");
            assert_eq!(method, decoded);
        }
    }

    #[test]
    fn serde_roundtrip_airplane_mode() {
        let airplane = AirplaneMode {
            enabled: true,
            any_hardware_killed: false,
            wifi: RadioState {
                enabled: false,
                hardware_enabled: true,
                present: true,
            },
            wwan: RadioState {
                enabled: false,
                hardware_enabled: true,
                present: false,
            },
            bluetooth: RadioState {
                enabled: false,
                hardware_enabled: true,
                present: true,
            },
        };
        let json = serde_json::to_value(airplane).expect("expected value");
        let decoded: AirplaneMode = serde_json::from_value(json).expect("expected value");
        assert_eq!(airplane, decoded);
    }
}
