//! Backend A/B comparison: the native PipeWire mirror against the wpctl
//! snapshot, taken from the same live session. This is the data analogue of
//! the VDOM pixel diff: the parity gate that must be clean before the native
//! backend becomes the default (stage 6 of the audio-native-backend plan).
//!
//! Identity: wpctl ids are PipeWire object numbers while native ids are node
//! names; `WpctlDevice::node_name` (the raw `wpctl status --name` token)
//! bridges the two. Volumes are on the shared cubic user scale.
//!
//! Parity contract (what must be *identical*): the device sets, volumes,
//! mute flags, and session defaults. Label/type/connection fields are
//! enrichment and deliberately allowed to differ - the native backend
//! carries the pactl-quality route data (stage 4), so it can be strictly
//! more accurate than wpctl (HDMI monitors, jack vs pci). Those deltas are
//! reported, not failed.
//!
//! One device-set allowance mirrors WirePlumber policy: bluetooth HFP
//! source nodes exist in the PipeWire registry and are fully usable, but
//! WirePlumber hides them from `wpctl status` until a client actually
//! records from them. A bluetooth input that wpctl does not list is an
//! allowed delta (reported as enrichment); everything else missing on
//! either side is a parity violation.

use crate::pipewire_backend::NativeSnapshot;
use crate::wpctl::WpctlSnapshot;

/// wpctl displays volumes rounded to two decimals; anything within one
/// displayed step is the same value.
pub const VOLUME_TOLERANCE: f64 = 0.011;

/// One parity violation between the backends.
#[derive(Debug, Clone, PartialEq)]
pub enum AbDifference {
    /// A device the other backend does not expose (identified by node name
    /// and direction).
    MissingDevice {
        node_name: String,
        is_sink: bool,
        in_native: bool,
    },
    /// Volume mismatch beyond the display tolerance.
    Volume {
        node_name: String,
        native: f64,
        wpctl: f64,
    },
    /// Mute flag mismatch.
    Mute {
        node_name: String,
        native: bool,
        wpctl: bool,
    },
    /// Session default sink/source mismatch (node names).
    Default {
        is_sink: bool,
        native: Option<String>,
        wpctl: Option<String>,
    },
}

/// Informational enrichment deltas (allowed, reported for the record).
#[derive(Debug, Clone, PartialEq)]
pub struct EnrichmentDelta {
    pub node_name: String,
    pub field: &'static str,
    pub native: String,
    pub wpctl: String,
}

/// Full A/B result for one quiescent moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AbReport {
    pub differences: Vec<AbDifference>,
    pub enrichment_deltas: Vec<EnrichmentDelta>,
    /// Bluetooth input nodes the native mirror exposes but WirePlumber
    /// policy-hides (allowed, reported for the record).
    pub policy_hidden: Vec<String>,
}

impl AbReport {
    /// The parity gate: true when only allowed deltas remain.
    pub fn is_clean(&self) -> bool {
        self.differences.is_empty()
    }
}

/// Compare a native mirror against a wpctl snapshot of the same session.
pub fn compare(native: &NativeSnapshot, wpctl: &WpctlSnapshot) -> AbReport {
    let mut report = AbReport::default();

    let wpctl_sinks: HashMap<&str, &_> = wpctl
        .sinks
        .iter()
        .map(|d| (d.node_name.as_str(), d))
        .collect();
    let wpctl_sources: HashMap<&str, &_> = wpctl
        .sources
        .iter()
        .map(|d| (d.node_name.as_str(), d))
        .collect();

    let directions: [(&str, bool, &Vec<_>, &_); 2] = [
        ("sink", true, &native.sinks, &wpctl_sinks),
        ("source", false, &native.sources, &wpctl_sources),
    ];
    for (_label, is_sink, native_devices, wpctl_devices) in directions {
        // WirePlumber policy allowance: bluetooth HFP sources it hides from
        // wpctl status until a client records. Present in the registry and
        // fully usable, so the native mirror keeps them (reported only).
        let policy_hidden: Vec<&str> = native_devices
            .iter()
            .filter(|device| {
                !is_sink
                    && device.connection_type.as_deref() == Some("bluetooth")
                    && !wpctl_devices.contains_key(device.id.as_str())
            })
            .map(|device| device.id.as_str())
            .collect();
        for id in &policy_hidden {
            if !report.policy_hidden.iter().any(|n| n == id) {
                report.policy_hidden.push((*id).to_string());
            }
        }
        for device in native_devices.iter() {
            if policy_hidden.contains(&device.id.as_str()) {
                continue;
            }
            match wpctl_devices.get(device.id.as_str()) {
                None => report.differences.push(AbDifference::MissingDevice {
                    node_name: device.id.clone(),
                    is_sink,
                    in_native: true,
                }),
                Some(wp) => {
                    if (device.volume - wp.volume).abs() > VOLUME_TOLERANCE {
                        report.differences.push(AbDifference::Volume {
                            node_name: device.id.clone(),
                            native: device.volume,
                            wpctl: wp.volume,
                        });
                    }
                    if device.muted != wp.muted {
                        report.differences.push(AbDifference::Mute {
                            node_name: device.id.clone(),
                            native: device.muted,
                            wpctl: wp.muted,
                        });
                    }
                    if device.name != wp.name {
                        report.enrichment_deltas.push(EnrichmentDelta {
                            node_name: device.id.clone(),
                            field: "name",
                            native: device.name.clone(),
                            wpctl: wp.name.clone(),
                        });
                    }
                    if device.device_type != wp.device_type {
                        report.enrichment_deltas.push(EnrichmentDelta {
                            node_name: device.id.clone(),
                            field: "device_type",
                            native: device.device_type.clone(),
                            wpctl: wp.device_type.clone(),
                        });
                    }
                    if device.connection_type != wp.connection_type {
                        report.enrichment_deltas.push(EnrichmentDelta {
                            node_name: device.id.clone(),
                            field: "connection_type",
                            native: device.connection_type.clone().unwrap_or_default(),
                            wpctl: wp.connection_type.clone().unwrap_or_default(),
                        });
                    }
                }
            }
        }
        for node_name in wpctl_devices.keys() {
            if !native_devices.iter().any(|d| d.id == *node_name) {
                report.differences.push(AbDifference::MissingDevice {
                    node_name: (*node_name).to_string(),
                    is_sink,
                    in_native: false,
                });
            }
        }
    }

    // Defaults: wpctl stores numeric ids; resolve through node_name.
    let wpctl_default_sink = wpctl
        .default_sink
        .as_deref()
        .and_then(|id| wpctl.sinks.iter().find(|d| d.id == id))
        .map(|d| d.node_name.clone());
    let wpctl_default_source = wpctl
        .default_source
        .as_deref()
        .and_then(|id| wpctl.sources.iter().find(|d| d.id == id))
        .map(|d| d.node_name.clone());
    if native.default_sink != wpctl_default_sink {
        report.differences.push(AbDifference::Default {
            is_sink: true,
            native: native.default_sink.clone(),
            wpctl: wpctl_default_sink,
        });
    }
    if native.default_source != wpctl_default_source {
        report.differences.push(AbDifference::Default {
            is_sink: false,
            native: native.default_source.clone(),
            wpctl: wpctl_default_source,
        });
    }

    report
}

use std::collections::HashMap;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pactl::AudioDevice;
    use crate::wpctl::{WpctlDevice, WpctlDeviceKind};

    fn native_snapshot() -> NativeSnapshot {
        NativeSnapshot {
            cards: Default::default(),
            graph: Default::default(),
            retired_links: Default::default(),
            sinks: vec![
                AudioDevice {
                    id: "alsa_output.analog".to_string(),
                    name: "Analog".to_string(),
                    device_type: "card".to_string(),
                    connection_type: Some("jack".to_string()),
                    volume: 0.25,
                    muted: false,
                },
                AudioDevice {
                    id: "alsa_output.hdmi".to_string(),
                    name: "LS49AG95".to_string(),
                    device_type: "display".to_string(),
                    connection_type: Some("hdmi".to_string()),
                    volume: 0.39,
                    muted: false,
                },
            ],
            sources: vec![AudioDevice {
                id: "alsa_input.mic".to_string(),
                name: "Mic".to_string(),
                device_type: "microphone".to_string(),
                connection_type: Some("jack".to_string()),
                volume: 1.0,
                muted: true,
            }],
            default_sink: Some("alsa_output.analog".to_string()),
            default_source: None,
        }
    }

    fn wpctl_snapshot() -> WpctlSnapshot {
        WpctlSnapshot {
            sinks: vec![
                WpctlDevice {
                    id: "66".to_string(),
                    node_name: "alsa_output.analog".to_string(),
                    name: "Analog".to_string(),
                    volume: 0.25,
                    muted: false,
                    default: true,
                    kind: WpctlDeviceKind::Sink,
                    device_type: "card".to_string(),
                    connection_type: Some("pci".to_string()),
                },
                WpctlDevice {
                    id: "141".to_string(),
                    node_name: "alsa_output.hdmi".to_string(),
                    name: "DisplayPort 2".to_string(),
                    volume: 0.39,
                    muted: false,
                    default: false,
                    kind: WpctlDeviceKind::Sink,
                    device_type: "card".to_string(),
                    connection_type: Some("pci".to_string()),
                },
            ],
            sources: vec![WpctlDevice {
                id: "68".to_string(),
                node_name: "alsa_input.mic".to_string(),
                name: "Mic".to_string(),
                volume: 1.0,
                muted: true,
                default: false,
                kind: WpctlDeviceKind::Source,
                device_type: "microphone".to_string(),
                connection_type: Some("jack".to_string()),
            }],
            default_sink: Some("66".to_string()),
            default_source: None,
        }
    }

    #[test]
    fn clean_snapshots_pass_with_enrichment_reported() {
        let report = compare(&native_snapshot(), &wpctl_snapshot());
        assert!(
            report.is_clean(),
            "parity violations: {:?}",
            report.differences
        );
        // Native enrichment vs wpctl's flat view: analog jack, and the hdmi
        // sink's label, type, and connection.
        assert_eq!(
            report.enrichment_deltas.len(),
            4,
            "{:?}",
            report.enrichment_deltas
        );
        assert!(
            report
                .enrichment_deltas
                .iter()
                .any(|d| d.node_name == "alsa_output.hdmi" && d.field == "name")
        );
        assert!(
            report
                .enrichment_deltas
                .iter()
                .any(|d| d.node_name == "alsa_output.hdmi" && d.field == "connection_type")
        );
    }

    #[test]
    fn volume_mismatch_is_detected() {
        let mut mutated = wpctl_snapshot();
        mutated.sinks[0].volume = 0.5;
        let report = compare(&native_snapshot(), &mutated);
        assert!(!report.is_clean());
        assert_eq!(
            report.differences,
            vec![AbDifference::Volume {
                node_name: "alsa_output.analog".to_string(),
                native: 0.25,
                wpctl: 0.5,
            }]
        );
    }

    #[test]
    fn mute_mismatch_is_detected() {
        let mut mutated = native_snapshot();
        mutated.sinks[1].muted = true;
        let report = compare(&mutated, &wpctl_snapshot());
        assert_eq!(
            report.differences,
            vec![AbDifference::Mute {
                node_name: "alsa_output.hdmi".to_string(),
                native: true,
                wpctl: false,
            }]
        );
    }

    #[test]
    fn missing_device_and_default_mismatch_are_detected() {
        let mut mutated = native_snapshot();
        mutated.sinks.remove(1);
        mutated.default_sink = Some("alsa_output.hdmi".to_string());
        let report = compare(&mutated, &wpctl_snapshot());
        assert!(report.differences.contains(&AbDifference::MissingDevice {
            node_name: "alsa_output.hdmi".to_string(),
            is_sink: true,
            in_native: false,
        }));
        assert!(report.differences.contains(&AbDifference::Default {
            is_sink: true,
            native: Some("alsa_output.hdmi".to_string()),
            wpctl: Some("alsa_output.analog".to_string()),
        }));
    }

    /// Read the mean linear channelVolume of a node from `pw-dump` (the
    /// independent observer for action parity).
    fn pw_dump_node_linear_volume(node_name: &str) -> anyhow::Result<f64> {
        let output = std::process::Command::new("pw-dump")
            .output()
            .map_err(|e| anyhow::anyhow!("pw-dump spawn failed: {e}"))?;
        let dump: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|e| anyhow::anyhow!("pw-dump json: {e}"))?;
        let objects = dump
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("pw-dump top level is not an array"))?;
        for object in objects {
            let info = &object["info"];
            let props = &info["props"];
            if props["node.name"].as_str() != Some(node_name) {
                continue;
            }
            let mut sum = 0.0;
            let mut count = 0u32;
            if let Some(entries) = info["params"]["Props"].as_array() {
                for entry in entries {
                    if let Some(values) = entry["channelVolumes"].as_array() {
                        for value in values {
                            sum += value.as_f64().unwrap_or(0.0);
                            count += 1;
                        }
                    }
                }
            }
            if count > 0 {
                return Ok(sum / f64::from(count));
            }
        }
        anyhow::bail!("node {node_name} not found in pw-dump")
    }

    fn pactl_set_volume(node_name: &str, percent: u32) {
        let status = std::process::Command::new("pactl")
            .args(["set-sink-volume", node_name, &format!("{percent}%")])
            .status()
            .expect("pactl spawn");
        assert!(status.success(), "pactl set-sink-volume failed");
    }

    /// Live A/B: parity gate, mutation check, and action parity on the real
    /// session. Uses the waft_test null sink (machine-specific by design).
    #[tokio::test]
    #[ignore]
    async fn live_backend_ab_and_action_parity() {
        let native =
            crate::pipewire_backend::NativeBackend::start().expect("native backend started");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !native.is_ready() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(native.is_ready(), "native backend ready");

        // 1. Parity gate at quiescence.
        let wp = crate::wpctl::snapshot().await.expect("wpctl snapshot");
        let native_snap = native.snapshot();
        for device in &native_snap.sources {
            eprintln!(
                "[ab] native source: {} connection={:?}",
                device.id, device.connection_type
            );
        }
        for device in &native_snap.sinks {
            eprintln!(
                "[ab] native sink: {} connection={:?}",
                device.id, device.connection_type
            );
        }
        let report = compare(&native_snap, &wp);
        eprintln!("[ab] enrichment deltas: {:?}", report.enrichment_deltas);
        assert!(
            report.is_clean(),
            "parity violations: {:?}",
            report.differences
        );
        eprintln!(
            "[ab] enrichment deltas (allowed): {:#?}",
            report.enrichment_deltas
        );

        let test_id = wp
            .sinks
            .iter()
            .find(|d| d.node_name == "waft_test")
            .map(|d| d.id.clone())
            .expect("waft_test sink present");

        // 2. Mutation check: an independent writer (pactl) changes the
        // volume; both backends must observe the same new value.
        struct Restore<'a>(&'a str);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                pactl_set_volume(self.0, 100);
            }
        }
        let _restore = Restore("waft_test");
        pactl_set_volume("waft_test", 45);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut both_seen = false;
        while std::time::Instant::now() < deadline {
            let native_volume = native
                .snapshot()
                .sinks
                .iter()
                .find(|d| d.id == "waft_test")
                .map(|d| d.volume);
            if native_volume.is_some_and(|v| (v - 0.45).abs() < 0.011) {
                let wp = crate::wpctl::snapshot().await.expect("wpctl snapshot");
                let wp_volume = wp
                    .sinks
                    .iter()
                    .find(|d| d.node_name == "waft_test")
                    .map(|d| d.volume);
                if wp_volume.is_some_and(|v| (v - 0.45).abs() < 0.011) {
                    both_seen = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(both_seen, "both backends observed the mutated volume");

        // 3. Action parity: the same logical write through each backend
        // must land the same underlying PipeWire state (pw-dump observer).
        native
            .send_command(crate::pipewire_backend::NativeCommand::SetVolume {
                node_name: "waft_test".to_string(),
                ui_volume: 0.6,
            })
            .expect("native SetVolume");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut landed = false;
        while std::time::Instant::now() < deadline {
            if pw_dump_node_linear_volume("waft_test")
                .map(|v| (v - 0.6_f64.powi(3)).abs() < 0.005)
                .unwrap_or(false)
            {
                landed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(landed, "native SetVolume reached PipeWire as linear 0.6^3");

        crate::wpctl::set_volume(&test_id, 0.3)
            .await
            .expect("wpctl set_volume");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut landed = false;
        while std::time::Instant::now() < deadline {
            if pw_dump_node_linear_volume("waft_test")
                .map(|v| (v - 0.3_f64.powi(3)).abs() < 0.005)
                .unwrap_or(false)
            {
                landed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(landed, "wpctl SetVolume reached PipeWire as linear 0.3^3");

        drop(native);
        // _restore sets 100% on drop.
    }

    #[test]
    fn bluetooth_hfp_input_is_an_allowed_policy_delta() {
        let mut native = native_snapshot();
        native.sources.push(AudioDevice {
            id: "bluez_input.XX".to_string(),
            name: "Headset Mic".to_string(),
            device_type: "headset".to_string(),
            connection_type: Some("bluetooth".to_string()),
            volume: 1.0,
            muted: false,
        });
        let report = compare(&native, &wpctl_snapshot());
        assert!(
            report.is_clean(),
            "bluetooth HFP input must be an allowed delta: {:?}",
            report.differences
        );
        assert_eq!(report.policy_hidden, vec!["bluez_input.XX".to_string()]);
        // The same node as a SINK, or without the bluetooth connection, is
        // still a hard failure.
        let mut native_sink = native_snapshot();
        native_sink.sinks.push(AudioDevice {
            id: "bluez_output.XX".to_string(),
            name: "Headset".to_string(),
            device_type: "headset".to_string(),
            connection_type: Some("bluetooth".to_string()),
            volume: 0.4,
            muted: false,
        });
        let report = compare(&native_sink, &wpctl_snapshot());
        assert!(!report.is_clean());
    }

    #[test]
    fn volume_within_display_tolerance_passes() {
        let mut native = native_snapshot();
        // wpctl rounds to two decimals: 0.385 displays as 0.39 (0.39 - 0.385
        // = 0.005, inside the tolerance).
        native.sinks[1].volume = 0.385;
        let report = compare(&native, &wpctl_snapshot());
        assert!(report.is_clean(), "{:?}", report.differences);
    }
}
