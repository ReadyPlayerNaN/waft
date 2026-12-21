//! Audio plugin composition: backend selection, state, actions, entity
//! building, and the per-backend change monitors. Backend implementations
//! live in the library modules (`pactl`, `wpctl`, `pipewire_backend`).

use std::sync::LazyLock;

use anyhow::{Context, Result};
use log::{debug, error, info, warn};
use std::sync::{Arc, Mutex as StdMutex};
use waft_plugin::*;

static I18N: LazyLock<waft_i18n::I18n> = LazyLock::new(|| {
    waft_i18n::I18n::new(&[
        ("en-US", include_str!("../locales/en-US/audio.ftl")),
        ("cs-CZ", include_str!("../locales/cs-CZ/audio.ftl")),
    ])
});

fn i18n() -> &'static waft_i18n::I18n {
    &I18N
}

use crate::pactl::{self, AudioEvent, CardInfo, CardPortMap, SinkInfo, SourceInfo};
use crate::pipewire_backend;
use crate::virtual_device_config::{self, VirtualDeviceConfig, VirtualDeviceKind};
use crate::wpctl;

/// Runtime state for a waft-managed virtual audio device.
#[derive(Clone)]
struct VirtualDeviceState {
    config: VirtualDeviceConfig,
    module_index: Option<u32>,
}

/// Shared audio state, accessible from both the plugin and the event monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AudioBackend {
    #[default]
    Pactl,
    Wpctl,
    /// Native PipeWire backend (stage 1: snapshot only, opt-in via
    /// WAFT_AUDIO_BACKEND=native).
    Native,
}

#[derive(Clone, Default)]
struct AudioState {
    mixer: crate::mixer::Tracks,
    output_devices: Vec<pactl::AudioDevice>,
    default_output: Option<String>,
    input_devices: Vec<pactl::AudioDevice>,
    default_input: Option<String>,
    available: bool,
    backend: AudioBackend,
    graph: entity::audio::AudioGraph,
    presets: crate::routing_presets::Presets,
    /// Raw sink info for building card entities.
    sinks: Vec<SinkInfo>,
    /// Raw source info for building card entities.
    sources: Vec<SourceInfo>,
    /// Card info for building card entities.
    cards: Vec<CardInfo>,
    native_cards: std::collections::BTreeMap<String, entity::audio::AudioCard>,
    /// Card port map for display labels.
    card_ports: CardPortMap,
    /// Waft-managed virtual devices.
    virtual_devices: Vec<VirtualDeviceState>,
    /// Native PipeWire backend handle (only when selected).
    native: Option<Arc<pipewire_backend::NativeBackend>>,
}

/// Audio plugin.
///
/// State is stored in `Arc<StdMutex<AudioState>>` so the background event
/// monitor can update it and then call `notifier.notify()`.
struct AudioPlugin {
    state: Arc<StdMutex<AudioState>>,
}

impl AudioPlugin {
    async fn new() -> Result<(Self, Arc<StdMutex<AudioState>>)> {
        let state = Arc::new(StdMutex::new(AudioState::default()));

        // Native PipeWire backend is the default on PipeWire systems (stage
        // 6 of the audio-native-backend plan): its start() fails fast when
        // the PipeWire socket is unreachable (PulseAudio-only systems),
        // falling back to the CLI selection below. WAFT_AUDIO_BACKEND is an
        // explicit override: "native" forces the attempt and warns on
        // failure, "pactl"/"wpctl" skip the native backend entirely.
        let forced = std::env::var("WAFT_AUDIO_BACKEND").ok();
        let cli_selected = matches!(forced.as_deref(), Some("pactl") | Some("wpctl"));
        if !cli_selected {
            match pipewire_backend::NativeBackend::start() {
                Ok(native) => {
                    {
                        let mut s = lock_or_recover(&state);
                        s.available = true;
                        s.presets = crate::routing_presets::Presets::load().unwrap_or_else(|e| {
                            warn!("[patchbay] failed to read presets: {e}");
                            Default::default()
                        });
                        s.backend = AudioBackend::Native;
                        s.native = Some(Arc::new(native));
                    }
                    info!("[audio] native PipeWire backend selected; waiting for initial snapshot");
                    // One-time bounded convergence wait for the initial
                    // registry round-trip (startup only, not an event loop).
                    for _ in 0..40 {
                        let ready = lock_or_recover(&state)
                            .native
                            .as_ref()
                            .is_some_and(|native| native.is_ready());
                        if ready {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                    if let Err(e) = reload_all(&state).await {
                        warn!("[audio] native backend initial reload failed: {e}");
                    }
                    reconcile_virtual_devices_native(&state);
                    let ready = lock_or_recover(&state)
                        .native
                        .as_ref()
                        .is_some_and(|native| native.is_ready());
                    if !ready {
                        warn!(
                            "[audio] native backend did not become ready within 2s; audio panel may be empty until change events arrive"
                        );
                    }
                    info!("[audio] initial audio state loaded");
                    return Ok((
                        Self {
                            state: state.clone(),
                        },
                        state,
                    ));
                }
                Err(e) => {
                    warn!("[audio] native backend unavailable ({e}); falling back to CLI backends");
                }
            }
        }

        // Prefer pactl for full card + virtual-device support, but fall back to
        // wpctl when PipeWire is available without a working PulseAudio compat socket.
        let backend = if pactl::is_available().await {
            AudioBackend::Pactl
        } else if wpctl::is_available().await {
            AudioBackend::Wpctl
        } else {
            warn!("[audio] no working pactl/wpctl audio backend available");
            return Ok((
                Self {
                    state: state.clone(),
                },
                state,
            ));
        };

        {
            let mut s = lock_or_recover(&state);
            s.available = true;
            s.backend = backend;
        }
        info!("[audio] audio backend is available via {backend:?}");

        // Reconcile persisted virtual devices first so source filtering can
        // selectively expose waft-managed monitor sources on the first reload.
        reconcile_virtual_devices(&state).await;

        // Load initial state
        if let Err(e) = reload_all(&state).await {
            warn!("[audio] Failed to load initial state: {e}");
        }

        // A pactl backend that reports zero devices on startup is almost always
        // a half-broken PulseAudio compat layer (pactl info succeeds, list
        // fails). wpctl talks to PipeWire natively and is a better fallback
        // than publishing an empty audio panel.
        let pactl_produced_no_devices = {
            let s = lock_or_recover(&state);
            s.backend == AudioBackend::Pactl
                && s.output_devices.is_empty()
                && s.input_devices.is_empty()
        };
        if pactl_produced_no_devices && wpctl::is_available().await {
            warn!("[audio] pactl backend produced no devices; falling back to wpctl");
            lock_or_recover(&state).backend = AudioBackend::Wpctl;
            if let Err(e) = reload_all(&state).await {
                error!("[audio] wpctl fallback reload failed: {e}");
            }
        }

        info!("[audio] initial audio state loaded");

        Ok((
            Self {
                state: state.clone(),
            },
            state,
        ))
    }

    fn get_state(&self) -> AudioState {
        lock_or_recover(&self.state).clone()
    }
}

/// Reload all audio state from pactl into the shared state.
/// Fire a command at the native backend; confirmation arrives through the
/// param push -> change event -> notify path.
async fn native_port(state: &Arc<StdMutex<AudioState>>, name: &str, port: &str) -> Result<()> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    send_native_device_action(
        state,
        pipewire_backend::NativeCommand::SetPort {
            node_name: name.into(),
            port: port.into(),
            reply,
        },
    )?;
    tokio::time::timeout(std::time::Duration::from_secs(3), rx)
        .await
        .context("PipeWire port dispatch timed out")?
        .context("PipeWire port dispatch stopped")?
        .map_err(anyhow::Error::msg)
}
fn send_native_device_action(
    state: &Arc<StdMutex<AudioState>>,
    command: pipewire_backend::NativeCommand,
) -> Result<()> {
    let native = lock_or_recover(state)
        .native
        .clone()
        .ok_or_else(|| anyhow::anyhow!("[audio] native backend handle missing"))?;
    native
        .send_command(command)
        .map_err(|e| anyhow::anyhow!("[audio] native command failed: {e}"))
}

async fn native_default(state: &Arc<StdMutex<AudioState>>, name: &str, output: bool) -> Result<()> {
    anyhow::ensure!(
        output
            || !lock_or_recover(state)
                .input_devices
                .iter()
                .any(|d| d.id == name && d.device_type == entity::audio::SYNTHETIC_MONITOR),
        "A synthetic monitor is not a native capture default"
    );
    let (reply, rx) = tokio::sync::oneshot::channel();
    send_native_device_action(
        state,
        pipewire_backend::NativeCommand::SetDefault {
            node_name: name.into(),
            is_output: output,
            reply,
        },
    )?;
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut effective = rx.await??;
        effective
            .wait_for(|(sink, source)| {
                if output {
                    sink.as_deref() == Some(name)
                } else {
                    source.as_deref() == Some(name)
                }
            })
            .await?;
        Ok::<(), anyhow::Error>(())
    })
    .await
    .context("WirePlumber did not confirm the requested default")??;
    reload_all(state).await
}

async fn reload_all(state: &Arc<StdMutex<AudioState>>) -> Result<()> {
    let backend = lock_or_recover(state).backend;
    match backend {
        AudioBackend::Pactl => {
            let card_ports = pactl::get_card_port_info().await.unwrap_or_default();
            lock_or_recover(state).card_ports = card_ports.clone();

            reload_sinks(state, &card_ports).await;
            reload_sources(state, &card_ports).await;
            reload_cards(state).await;
        }
        AudioBackend::Native => {
            let Some(native) = lock_or_recover(state).native.clone() else {
                anyhow::bail!("[audio] native backend selected but the handle is missing");
            };
            let mut s = lock_or_recover(state);
            let snapshot = native.routing_snapshot();
            s.presets.confirm_retirements(&snapshot.retired_links);
            let mut graph = snapshot.graph;
            if native.is_ready()
                && !native.is_failed()
                && let Some(edit) = s.presets.reconcile(&graph)
            {
                native.send_command(edit)?;
            }
            graph.presets = s.presets.names();
            graph.active = s.presets.active.clone();
            s.graph = graph;
            s.card_ports.clear();
            s.cards.clear();
            s.sinks.clear();
            s.sources.clear();
            s.native_cards = snapshot.cards;
            s.default_output = snapshot.default_sink;
            s.default_input = snapshot.default_source;
            s.output_devices = snapshot.sinks;
            s.input_devices = snapshot.sources;

            // PipeWire has no separate registry node for a sink's monitor
            // (pipewire-pulse synthesizes the pulse-source view). Mirror the
            // pactl path's parity contract: waft-managed virtual devices with
            // an input side expose a "Monitor of {label}" source tracking the
            // sink's volume.
            let virtual_monitors: Vec<(String, String)> = s
                .virtual_devices
                .iter()
                .filter(|vd| vd.config.kind.exposes_input())
                .map(|vd| (vd.config.monitor_source_name(), vd.config.label.clone()))
                .collect();
            for (monitor_id, label) in virtual_monitors {
                if s.input_devices.iter().any(|d| d.id == monitor_id) {
                    continue;
                }
                let sink_id = monitor_id
                    .strip_suffix(".monitor")
                    .map(str::to_string)
                    .unwrap_or_else(|| monitor_id.clone());
                let Some(sink) = s
                    .output_devices
                    .iter()
                    .find(|d| d.id == sink_id)
                    .map(|d| (d.volume, d.muted))
                else {
                    continue;
                };
                s.input_devices.push(pactl::AudioDevice {
                    id: monitor_id,
                    name: format!("Monitor of {label}"),
                    device_type: entity::audio::SYNTHETIC_MONITOR.into(),
                    connection_type: None,
                    volume: sink.0,
                    muted: sink.1,
                });
            }
        }
        AudioBackend::Wpctl => {
            let snapshot = wpctl::snapshot().await?;
            let mut s = lock_or_recover(state);
            s.card_ports.clear();
            s.cards.clear();
            s.sinks.clear();
            s.sources.clear();
            s.default_output = snapshot.default_sink.clone();
            s.default_input = snapshot.default_source.clone();
            s.output_devices = snapshot
                .sinks
                .into_iter()
                .map(|device| pactl::AudioDevice {
                    id: device.id,
                    name: device.name,
                    device_type: device.device_type,
                    connection_type: device.connection_type,
                    volume: device.volume,
                    muted: device.muted,
                })
                .collect();
            s.input_devices = snapshot
                .sources
                .into_iter()
                .map(|device| pactl::AudioDevice {
                    id: device.id,
                    name: device.name,
                    device_type: device.device_type,
                    connection_type: device.connection_type,
                    volume: device.volume,
                    muted: device.muted,
                })
                .collect();
        }
    }

    Ok(())
}

/// Reload sink (output) state.
async fn reload_sinks(state: &Arc<StdMutex<AudioState>>, card_ports: &CardPortMap) {
    let backend = lock_or_recover(state).backend;
    if backend != AudioBackend::Pactl {
        return;
    }

    match pactl::get_default_sink().await {
        Ok(default) => {
            lock_or_recover(state).default_output = Some(default);
        }
        Err(e) => {
            warn!("[audio] Failed to read default sink: {e}");
        }
    }

    match pactl::get_sinks().await {
        Ok(sinks) => {
            let devices: Vec<pactl::AudioDevice> = sinks
                .iter()
                .map(|s| pactl::AudioDevice::from_sink(s, card_ports))
                .collect();
            let mut s = lock_or_recover(state);
            s.output_devices = devices;
            s.sinks = sinks;
        }
        Err(e) => {
            warn!("[audio] Failed to list sinks: {e}");
        }
    }
}

fn monitor_source_name(base_sink_name: &str) -> String {
    format!("{base_sink_name}.monitor")
}

fn source_allowed_in_waft(source: &SourceInfo, virtual_devices: &[VirtualDeviceState]) -> bool {
    if !source.name.contains(".monitor") {
        return true;
    }

    virtual_devices.iter().any(|vd| {
        vd.config.kind.exposes_input() && monitor_source_name(&vd.config.sink_name) == source.name
    })
}

/// Reload source (input) state.
async fn reload_sources(state: &Arc<StdMutex<AudioState>>, card_ports: &CardPortMap) {
    let backend = lock_or_recover(state).backend;
    if backend != AudioBackend::Pactl {
        return;
    }

    match pactl::get_default_source().await {
        Ok(default) => {
            lock_or_recover(state).default_input = Some(default);
        }
        Err(e) => {
            warn!("[audio] Failed to read default source: {e}");
        }
    }

    match pactl::get_sources().await {
        Ok(sources) => {
            let virtual_devices = lock_or_recover(state).virtual_devices.clone();
            let filtered_sources: Vec<SourceInfo> = sources
                .into_iter()
                .filter(|source| source_allowed_in_waft(source, &virtual_devices))
                .collect();
            let devices: Vec<pactl::AudioDevice> = filtered_sources
                .iter()
                .map(|s| pactl::AudioDevice::from_source(s, card_ports))
                .collect();
            let mut s = lock_or_recover(state);
            s.input_devices = devices;
            s.sources = filtered_sources;
        }
        Err(e) => {
            warn!("[audio] Failed to list sources: {e}");
        }
    }
}

/// Reload card state.
async fn reload_cards(state: &Arc<StdMutex<AudioState>>) {
    let backend = lock_or_recover(state).backend;
    if backend != AudioBackend::Pactl {
        return;
    }

    match pactl::get_cards().await {
        Ok(cards) => {
            lock_or_recover(state).cards = cards;
        }
        Err(e) => {
            warn!("[audio] Failed to reload cards: {e}");
        }
    }
}

/// Reconcile virtual devices for the native backend: create missing null
/// sinks through the PipeWire connection (nodes are owned by the daemon's
/// session, not a module index) and track them for entity marking.
fn reconcile_virtual_devices_native(state: &Arc<StdMutex<AudioState>>) {
    let Some(native) = lock_or_recover(state).native.clone() else {
        return;
    };

    let configs = virtual_device_config::read_virtual_devices();
    if configs.is_empty() {
        return;
    }

    let snapshot = native.snapshot();
    for config in configs {
        let present = (config.kind.exposes_output()
            && snapshot.sinks.iter().any(|d| d.id == config.sink_name))
            || (config.kind.exposes_input()
                && snapshot
                    .sources
                    .iter()
                    .any(|d| d.id == config.monitor_source_name()));
        if !present {
            info!(
                "[audio] native: recreating virtual device '{}'",
                config.sink_name
            );
            if let Err(e) = native.send_command(pipewire_backend::NativeCommand::CreateNullSink {
                node_name: config.sink_name.clone(),
                description: config.label.clone(),
            }) {
                error!(
                    "[audio] native: failed to recreate virtual device '{}': {e}",
                    config.sink_name
                );
            }
        }
        lock_or_recover(state)
            .virtual_devices
            .push(VirtualDeviceState {
                config,
                module_index: None,
            });
    }
}

/// Reconcile virtual devices from config: load missing modules, track indices.
async fn reconcile_virtual_devices(state: &Arc<StdMutex<AudioState>>) {
    if lock_or_recover(state).backend != AudioBackend::Pactl {
        return;
    }

    let configs = virtual_device_config::read_virtual_devices();
    if configs.is_empty() {
        return;
    }

    let loaded_modules = match pactl::list_modules_short().await {
        Ok(modules) => modules,
        Err(e) => {
            warn!("[audio] Failed to list modules for virtual device reconciliation: {e}");
            Vec::new()
        }
    };

    let mut virtual_devices = Vec::new();

    for config in configs {
        // Check if the module is already loaded by scanning arguments for sink_name
        let existing = loaded_modules
            .iter()
            .find(|m| m.name == "module-null-sink" && m.arguments.contains(&config.sink_name));

        let module_index = if let Some(m) = existing {
            debug!(
                "[audio] Virtual device '{}' already loaded as module {}",
                config.sink_name, m.index
            );
            Some(m.index)
        } else {
            // Load the missing module
            let result = pactl::load_null_sink(&config.sink_name, &config.label).await;
            match result {
                Ok(idx) => {
                    info!(
                        "[audio] Loaded virtual device '{}' as module {}",
                        config.sink_name, idx
                    );
                    Some(idx)
                }
                Err(e) => {
                    error!(
                        "[audio] Failed to load virtual device '{}': {e}",
                        config.sink_name
                    );
                    None
                }
            }
        };

        virtual_devices.push(VirtualDeviceState {
            config,
            module_index,
        });
    }

    lock_or_recover(state).virtual_devices = virtual_devices;
}

#[async_trait::async_trait]
impl Plugin for AudioPlugin {
    fn can_stop(&self) -> bool {
        !lock_or_recover(&self.state).presets.background()
    }
    fn get_entities(&self) -> Vec<Entity> {
        let state = self.get_state();

        let mut entities: Vec<_> = state
            .mixer
            .iter()
            .map(|(id, track)| {
                Entity::new(
                    Urn::new("audio", entity::audio::MIXER_ENTITY_TYPE, id),
                    entity::audio::MIXER_ENTITY_TYPE,
                    track,
                )
            })
            .collect();
        if !state.available {
            return entities;
        }

        if state.backend == AudioBackend::Native {
            entities.push(Entity::new(
                Urn::new("audio", entity::audio::GRAPH_ENTITY_TYPE, "live"),
                entity::audio::GRAPH_ENTITY_TYPE,
                &state.graph,
            ));
        }
        // Output devices (audio-device entities for overview)
        for device in &state.output_devices {
            let is_default = state.default_output.as_deref() == Some(&device.id);
            let virtual_match = state
                .virtual_devices
                .iter()
                .find(|vd| vd.config.kind.exposes_output() && vd.config.sink_name == device.id);
            let is_virtual = virtual_match.is_some();

            let audio_device = entity::audio::AudioDevice {
                name: device.name.clone(),
                volume: device.volume,
                muted: device.muted,
                default: is_default,
                kind: entity::audio::AudioDeviceKind::Output,
                device_type: device.device_type.clone(),
                connection_type: device.connection_type.clone(),
                virtual_device: is_virtual,
                sink_name: virtual_match.map(|vd| vd.config.sink_name.clone()),
            };
            entities.push(Entity::new(
                Urn::new("audio", entity::audio::ENTITY_TYPE, &device.id),
                entity::audio::ENTITY_TYPE,
                &audio_device,
            ));
        }

        // Input devices (audio-device entities for overview)
        for device in &state.input_devices {
            let is_default = state.default_input.as_deref() == Some(&device.id);
            let virtual_match = state.virtual_devices.iter().find(|vd| {
                vd.config.kind.exposes_input()
                    && monitor_source_name(&vd.config.sink_name) == device.id
            });
            let is_virtual = virtual_match.is_some();

            let audio_device = entity::audio::AudioDevice {
                name: device.name.clone(),
                volume: device.volume,
                muted: device.muted,
                default: is_default,
                kind: entity::audio::AudioDeviceKind::Input,
                device_type: device.device_type.clone(),
                connection_type: device.connection_type.clone(),
                virtual_device: is_virtual,
                sink_name: virtual_match.map(|vd| vd.config.sink_name.clone()),
            };
            entities.push(Entity::new(
                Urn::new("audio", entity::audio::ENTITY_TYPE, &device.id),
                entity::audio::ENTITY_TYPE,
                &audio_device,
            ));
        }

        if state.backend == AudioBackend::Native {
            for (name, card) in &state.native_cards {
                entities.push(Entity::new(
                    Urn::new("audio", entity::audio::CARD_ENTITY_TYPE, name),
                    entity::audio::CARD_ENTITY_TYPE,
                    card,
                ));
            }
        }
        // Audio card entities (for settings)
        for card in &state.cards {
            let card_entity = build_card_entity(card, &state);
            entities.push(Entity::new(
                Urn::new("audio", entity::audio::CARD_ENTITY_TYPE, &card.name),
                entity::audio::CARD_ENTITY_TYPE,
                &card_entity,
            ));
        }

        entities
    }

    async fn handle_action(
        &self,
        urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        if action == "refresh-status" {
            reload_all(&self.state).await?;
            return Ok(serde_json::Value::Null);
        }

        let entity_type = urn.entity_type();

        if entity_type == entity::audio::MIXER_ENTITY_TYPE {
            // The subscription monitor is the only publisher of mixer snapshots.
            crate::mixer::act(urn.id(), &action, &params).await?;
            return Ok(serde_json::Value::Null);
        }
        if entity_type == entity::audio::GRAPH_ENTITY_TYPE {
            {
                let mut s = lock_or_recover(&self.state);
                let native = s.native.clone().context("patchbay requires PipeWire")?;
                let g = native.snapshot().graph;
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                match action.as_str() {
                    "connect" | "disconnect" => {
                        let output = params["output"].as_u64().context("missing output serial")?;
                        let input = params["input"].as_u64().context("missing input serial")?;
                        anyhow::ensure!(
                            g.ports.iter().any(|p| p.serial == output && p.output)
                                && g.ports.iter().any(|p| p.serial == input && !p.output),
                            "ports no longer available"
                        );
                        s.presets
                            .cable_action(output, input, action == "connect", |cmd| {
                                native.send_command(cmd)
                            })?;
                    }
                    "save-preset" => {
                        let strict = serde_json::from_value(
                            params
                                .get("connections")
                                .cloned()
                                .unwrap_or_else(|| serde_json::json!([])),
                        )?;
                        s.presets.save(
                            name,
                            &g,
                            &strict,
                            params["cables"].as_bool().unwrap_or(false),
                            params["auto"].as_bool().unwrap_or(false),
                        )?;
                    }
                    "apply-preset" => s.presets.apply(name)?,
                    "delete-preset" => s.presets.delete(name)?,
                    _ => anyhow::bail!("unknown patchbay action"),
                }
            }
            reload_all(&self.state).await?;
            return Ok(serde_json::Value::Null);
        }
        if entity_type == entity::audio::CARD_ENTITY_TYPE {
            self.handle_card_action(urn, action, params).await?;
            return Ok(serde_json::Value::Null);
        }

        let device_id = urn.id().to_string();

        // Determine if the target is an output or input device
        let (backend, is_output, is_input) = {
            let state = lock_or_recover(&self.state);
            let is_output = state.output_devices.iter().any(|d| d.id == device_id);
            let is_input = state.input_devices.iter().any(|d| d.id == device_id);
            (state.backend, is_output, is_input)
        };

        match action.as_str() {
            "set-volume" => {
                let volume = params
                    .get("value")
                    .and_then(waft_plugin::serde_json::Value::as_f64)
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);

                if is_output {
                    let result = match backend {
                        AudioBackend::Pactl => pactl::set_sink_volume(&device_id, volume).await,
                        AudioBackend::Wpctl => wpctl::set_volume(&device_id, volume).await,
                        AudioBackend::Native => send_native_device_action(
                            &self.state,
                            pipewire_backend::NativeCommand::SetVolume {
                                node_name: device_id.clone(),
                                ui_volume: volume,
                            },
                        ),
                    };
                    if let Err(e) = result {
                        error!("[audio] Failed to set sink volume: {e}");
                        return Err(e);
                    }
                } else if is_input {
                    let result = match backend {
                        AudioBackend::Pactl => pactl::set_source_volume(&device_id, volume).await,
                        AudioBackend::Wpctl => wpctl::set_volume(&device_id, volume).await,
                        AudioBackend::Native => send_native_device_action(
                            &self.state,
                            pipewire_backend::NativeCommand::SetVolume {
                                node_name: device_id.clone(),
                                ui_volume: volume,
                            },
                        ),
                    };
                    if let Err(e) = result {
                        error!("[audio] Failed to set source volume: {e}");
                        return Err(e);
                    }
                } else {
                    debug!("[audio] Unknown device for set-volume: {device_id}");
                }
            }
            "toggle-mute" => {
                if is_output {
                    let current_muted = lock_or_recover(&self.state)
                        .output_devices
                        .iter()
                        .find(|d| d.id == device_id)
                        .map(|d| d.muted)
                        .unwrap_or(false);
                    let new_muted = !current_muted;
                    let result = match backend {
                        AudioBackend::Pactl => pactl::set_sink_mute(&device_id, new_muted).await,
                        AudioBackend::Wpctl => wpctl::set_mute(&device_id, new_muted).await,
                        AudioBackend::Native => send_native_device_action(
                            &self.state,
                            pipewire_backend::NativeCommand::SetMute {
                                node_name: device_id.clone(),
                                muted: new_muted,
                            },
                        ),
                    };
                    if let Err(e) = result {
                        error!("[audio] Failed to toggle sink mute: {e}");
                        return Err(e);
                    }
                } else if is_input {
                    let current_muted = lock_or_recover(&self.state)
                        .input_devices
                        .iter()
                        .find(|d| d.id == device_id)
                        .map(|d| d.muted)
                        .unwrap_or(false);
                    let new_muted = !current_muted;
                    let result = match backend {
                        AudioBackend::Pactl => pactl::set_source_mute(&device_id, new_muted).await,
                        AudioBackend::Wpctl => wpctl::set_mute(&device_id, new_muted).await,
                        AudioBackend::Native => send_native_device_action(
                            &self.state,
                            pipewire_backend::NativeCommand::SetMute {
                                node_name: device_id.clone(),
                                muted: new_muted,
                            },
                        ),
                    };
                    if let Err(e) = result {
                        error!("[audio] Failed to toggle source mute: {e}");
                        return Err(e);
                    }
                } else {
                    debug!("[audio] Unknown device for toggle-mute: {device_id}");
                }
            }
            "set-default" => {
                if is_output {
                    let result = match backend {
                        AudioBackend::Pactl => pactl::set_default_sink(&device_id).await,
                        AudioBackend::Wpctl => wpctl::set_default(&device_id).await,
                        AudioBackend::Native => native_default(&self.state, &device_id, true).await,
                    };
                    if let Err(e) = result {
                        error!("[audio] Failed to set default sink: {e}");
                        return Err(e);
                    }
                    // WirePlumber's effective-default event is authoritative.
                    if backend != AudioBackend::Native {
                        reload_all(&self.state).await?;
                    }
                } else if is_input {
                    let result = match backend {
                        AudioBackend::Pactl => pactl::set_default_source(&device_id).await,
                        AudioBackend::Wpctl => wpctl::set_default(&device_id).await,
                        AudioBackend::Native => {
                            native_default(&self.state, &device_id, false).await
                        }
                    };
                    if let Err(e) = result {
                        error!("[audio] Failed to set default source: {e}");
                        return Err(e);
                    }
                    if backend != AudioBackend::Native {
                        reload_all(&self.state).await?;
                    }
                } else {
                    anyhow::bail!("Audio device is no longer available: {device_id}");
                }
            }
            "create-sink" => {
                self.handle_create_virtual_device(VirtualDeviceKind::Output, &params)
                    .await?;
                return Ok(serde_json::Value::Null);
            }
            "create-source" => {
                self.handle_create_virtual_device(VirtualDeviceKind::Input, &params)
                    .await?;
                return Ok(serde_json::Value::Null);
            }
            "create-duplex" => {
                self.handle_create_virtual_device(VirtualDeviceKind::Duplex, &params)
                    .await?;
                return Ok(serde_json::Value::Null);
            }
            "remove-sink" => {
                let sink_name = params
                    .get("sink_name")
                    .and_then(|v| v.as_str())
                    .context("missing 'sink_name' parameter")?;
                self.handle_remove_virtual_device(sink_name).await?;
                return Ok(serde_json::Value::Null);
            }
            "remove-source" => {
                let source_name = params
                    .get("source_name")
                    .and_then(|v| v.as_str())
                    .context("missing 'source_name' parameter")?;
                self.handle_remove_virtual_device(source_name).await?;
                return Ok(serde_json::Value::Null);
            }
            other => {
                debug!("[audio] Unknown action: {other}");
            }
        }

        Ok(serde_json::Value::Null)
    }
}

impl AudioPlugin {
    /// Create a virtual audio device backed by a null sink.
    async fn handle_create_virtual_device(
        &self,
        kind: VirtualDeviceKind,
        params: &serde_json::Value,
    ) -> anyhow::Result<()> {
        let label = params
            .get("label")
            .and_then(|v| v.as_str())
            .context("missing 'label' parameter")?;

        let base_name = virtual_device_config::sanitize_sink_name(label);

        let existing_configs: Vec<VirtualDeviceConfig> = lock_or_recover(&self.state)
            .virtual_devices
            .iter()
            .map(|vd| vd.config.clone())
            .collect();

        let sink_name =
            virtual_device_config::ensure_unique_sink_name(&base_name, &existing_configs);

        let config = VirtualDeviceConfig {
            kind,
            sink_name: sink_name.clone(),
            label: label.to_string(),
        };

        let backend = lock_or_recover(&self.state).backend;
        let module_index = match backend {
            AudioBackend::Native => {
                let native = lock_or_recover(&self.state)
                    .native
                    .clone()
                    .context("native backend handle missing")?;
                native
                    .send_command(pipewire_backend::NativeCommand::CreateNullSink {
                        node_name: sink_name.clone(),
                        description: label.to_string(),
                    })
                    .map_err(|e| anyhow::anyhow!("[audio] native create failed: {e}"))?;
                None
            }
            _ => Some(pactl::load_null_sink(&sink_name, label).await?),
        };

        {
            let mut state = lock_or_recover(&self.state);
            state.virtual_devices.push(VirtualDeviceState {
                config: config.clone(),
                module_index,
            });
        }

        // Persist to config; the PulseAudio default.pa sync only matters for
        // the pactl backend (PipeWire never reads it).
        let all_configs = self.collect_virtual_configs();
        if let Err(e) = virtual_device_config::save_virtual_devices(&all_configs) {
            error!("[audio] Failed to save virtual device config: {e}");
        }
        if module_index.is_some()
            && let Err(e) = virtual_device_config::sync_default_pa(&all_configs)
        {
            error!("[audio] Failed to sync default.pa: {e}");
        }

        info!("[audio] Created virtual device '{sink_name}'");
        Ok(())
    }

    /// Remove a virtual audio device by sink/source name.
    async fn handle_remove_virtual_device(&self, name: &str) -> anyhow::Result<()> {
        let module_index = {
            let state = lock_or_recover(&self.state);
            state
                .virtual_devices
                .iter()
                .find(|vd| {
                    vd.config.sink_name == name || monitor_source_name(&vd.config.sink_name) == name
                })
                .and_then(|vd| vd.module_index)
        };

        // Native: destroy the sink node (the monitor source dies with it).
        if lock_or_recover(&self.state).backend == AudioBackend::Native {
            let native = lock_or_recover(&self.state)
                .native
                .clone()
                .context("native backend handle missing")?;
            // The action may address the sink or its monitor source; both
            // resolve to the sink node.
            let sink_name = name
                .strip_suffix(".monitor")
                .map(str::to_string)
                .unwrap_or_else(|| name.to_string());
            native
                .send_command(pipewire_backend::NativeCommand::DestroyNode {
                    node_name: sink_name,
                })
                .map_err(|e| anyhow::anyhow!("[audio] native destroy failed: {e}"))?;
        }

        // Unload the module if we have an index
        if let Some(idx) = module_index
            && let Err(e) = pactl::unload_module(idx).await
        {
            error!("[audio] Failed to unload module {idx} for '{name}': {e}");
            return Err(e);
        }

        // Remove from state
        {
            let mut state = lock_or_recover(&self.state);
            state.virtual_devices.retain(|vd| {
                vd.config.sink_name != name && monitor_source_name(&vd.config.sink_name) != name
            });
        }

        // Persist
        let all_configs = self.collect_virtual_configs();
        if let Err(e) = virtual_device_config::save_virtual_devices(&all_configs) {
            error!("[audio] Failed to save virtual device config: {e}");
        }
        if let Err(e) = virtual_device_config::sync_default_pa(&all_configs) {
            error!("[audio] Failed to sync default.pa: {e}");
        }

        info!("[audio] Removed virtual device '{name}'");
        Ok(())
    }

    /// Collect all virtual device configs from current state.
    fn collect_virtual_configs(&self) -> Vec<VirtualDeviceConfig> {
        lock_or_recover(&self.state)
            .virtual_devices
            .iter()
            .map(|vd| vd.config.clone())
            .collect()
    }

    /// Handle actions on audio-card entities.
    async fn handle_card_action(
        &self,
        _urn: Urn,
        action: String,
        params: serde_json::Value,
    ) -> anyhow::Result<()> {
        if matches!(action.as_str(), "set-volume" | "toggle-mute")
            && lock_or_recover(&self.state).backend == AudioBackend::Native
        {
            let state = lock_or_recover(&self.state);
            let card = state
                .native_cards
                .get(_urn.id())
                .context("unknown audio card")?;
            let (name, muted) = if let Some(name) = params.get("sink").and_then(|v| v.as_str()) {
                (
                    name,
                    card.sinks
                        .iter()
                        .find(|s| s.sink_name == name)
                        .context("unknown card sink")?
                        .muted,
                )
            } else {
                let name = params
                    .get("source")
                    .and_then(|v| v.as_str())
                    .context("missing card source")?;
                (
                    name,
                    card.sources
                        .iter()
                        .find(|s| s.source_name == name)
                        .context("unknown card source")?
                        .muted,
                )
            };
            let command = if action == "toggle-mute" {
                pipewire_backend::NativeCommand::SetMute {
                    node_name: name.into(),
                    muted: !muted,
                }
            } else {
                pipewire_backend::NativeCommand::SetVolume {
                    node_name: name.into(),
                    ui_volume: params
                        .get("value")
                        .and_then(serde_json::Value::as_f64)
                        .context("missing volume")?
                        .clamp(0.0, 1.0),
                }
            };
            drop(state);
            return send_native_device_action(&self.state, command);
        }
        match action.as_str() {
            "set-profile" => {
                let card_name = _urn.id().to_string();
                let profile = params
                    .get("profile")
                    .and_then(|v| v.as_str())
                    .context("missing 'profile' parameter")?;
                if lock_or_recover(&self.state).backend == AudioBackend::Native {
                    send_native_device_action(
                        &self.state,
                        pipewire_backend::NativeCommand::SetProfile {
                            card_name,
                            profile_name: profile.to_string(),
                        },
                    )?;
                } else if let Err(e) = pactl::set_card_profile(&card_name, profile).await {
                    error!("[audio] Failed to set card profile: {e}");
                    return Err(e);
                }
            }
            "set-volume" => {
                let volume = params
                    .get("value")
                    .and_then(waft_plugin::serde_json::Value::as_f64)
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);

                if let Some(sink) = params.get("sink").and_then(|v| v.as_str()) {
                    if let Err(e) = pactl::set_sink_volume(sink, volume).await {
                        error!("[audio] Failed to set sink volume: {e}");
                        return Err(e);
                    }
                } else if let Some(source) = params.get("source").and_then(|v| v.as_str()) {
                    if let Err(e) = pactl::set_source_volume(source, volume).await {
                        error!("[audio] Failed to set source volume: {e}");
                        return Err(e);
                    }
                } else {
                    debug!("[audio] set-volume on card: missing 'sink' or 'source' param");
                }
            }
            "toggle-mute" => {
                if let Some(sink_name) = params.get("sink").and_then(|v| v.as_str()) {
                    let current_muted = lock_or_recover(&self.state)
                        .sinks
                        .iter()
                        .find(|s| s.name == sink_name)
                        .map(|s| s.muted)
                        .unwrap_or(false);
                    if let Err(e) = pactl::set_sink_mute(sink_name, !current_muted).await {
                        error!("[audio] Failed to toggle sink mute: {e}");
                        return Err(e);
                    }
                } else if let Some(source_name) = params.get("source").and_then(|v| v.as_str()) {
                    let current_muted = lock_or_recover(&self.state)
                        .sources
                        .iter()
                        .find(|s| s.name == source_name)
                        .map(|s| s.muted)
                        .unwrap_or(false);
                    if let Err(e) = pactl::set_source_mute(source_name, !current_muted).await {
                        error!("[audio] Failed to toggle source mute: {e}");
                        return Err(e);
                    }
                } else {
                    debug!("[audio] toggle-mute on card: missing 'sink' or 'source' param");
                }
            }
            "set-default" => {
                let sink = params.get("sink").and_then(|v| v.as_str());
                let source = params.get("source").and_then(|v| v.as_str());
                let name = sink.or(source).context("missing sink or source")?;
                let backend = lock_or_recover(&self.state).backend;
                match backend {
                    AudioBackend::Native => {
                        native_default(&self.state, name, sink.is_some()).await?;
                    }
                    AudioBackend::Wpctl => wpctl::set_default(name).await?,
                    AudioBackend::Pactl if sink.is_some() => pactl::set_default_sink(name).await?,
                    AudioBackend::Pactl => pactl::set_default_source(name).await?,
                }
                if backend != AudioBackend::Native {
                    reload_all(&self.state).await?;
                }
            }
            "set-sink-port" => {
                let sink = params
                    .get("sink")
                    .and_then(|v| v.as_str())
                    .context("missing 'sink' parameter")?;
                let port = params
                    .get("port")
                    .and_then(|v| v.as_str())
                    .context("missing 'port' parameter")?;
                if lock_or_recover(&self.state).backend == AudioBackend::Native {
                    native_port(&self.state, sink, port).await?;
                } else if let Err(e) = pactl::set_sink_port(sink, port).await {
                    error!("[audio] Failed to set sink port: {e}");
                    return Err(e);
                }
            }
            "set-source-port" => {
                let source = params
                    .get("source")
                    .and_then(|v| v.as_str())
                    .context("missing 'source' parameter")?;
                let port = params
                    .get("port")
                    .and_then(|v| v.as_str())
                    .context("missing 'port' parameter")?;
                if lock_or_recover(&self.state).backend == AudioBackend::Native {
                    native_port(&self.state, source, port).await?;
                } else if let Err(e) = pactl::set_source_port(source, port).await {
                    error!("[audio] Failed to set source port: {e}");
                    return Err(e);
                }
            }
            other => {
                debug!("[audio] Unknown card action: {other}");
            }
        }

        Ok(())
    }
}

/// Build an AudioCard entity from card info and current audio state.
fn build_card_entity(card: &CardInfo, state: &AudioState) -> entity::audio::AudioCard {
    let card_device_type = pactl::compute_device_type(
        card.form_factor.as_deref(),
        card.icon_name.as_deref(),
        None,
        false,
    );
    let card_connection_type = pactl::compute_connection_type(card.bus.as_deref(), None);

    let card_sinks: Vec<entity::audio::AudioCardSink> = state
        .sinks
        .iter()
        .filter(|sink| sink_matches_card(sink, &card.name))
        .map(|sink| {
            let label = pactl::compute_label(
                &sink.description,
                &sink.node_nick,
                &sink.device_id,
                &sink.active_port,
                &sink.icon_name,
                &sink.bus,
                &state.card_ports,
            );
            let sink_active_port_type = sink
                .ports
                .iter()
                .find(|p| Some(&p.name) == sink.active_port.as_ref())
                .and_then(|p| p.port_type.as_deref());
            let effective_port_type = match card.bus.as_deref() {
                Some("pci") => sink_active_port_type,
                _ => None,
            };
            let sink_device_type = pactl::compute_device_type(
                card.form_factor.as_deref(),
                card.icon_name.as_deref(),
                sink_active_port_type,
                false,
            );
            let sink_connection_type =
                pactl::compute_connection_type(card.bus.as_deref(), effective_port_type);
            entity::audio::AudioCardSink {
                sink_name: sink.name.clone(),
                name: label,
                volume: sink.volume_percent,
                muted: sink.muted,
                default: state.default_output.as_deref() == Some(&sink.name),
                active_port: sink.active_port.clone(),
                ports: sink
                    .ports
                    .iter()
                    .map(|p| entity::audio::AudioPort {
                        name: p.name.clone(),
                        description: p.description.clone(),
                        available: p.available,
                    })
                    .collect(),
                device_type: sink_device_type,
                connection_type: sink_connection_type,
            }
        })
        .collect();

    // Group sources that belong to this card (excluding .monitor sources, already filtered)
    let card_sources: Vec<entity::audio::AudioCardSource> = state
        .sources
        .iter()
        .filter(|source| source_matches_card(source, &card.name))
        .map(|source| {
            let label = pactl::compute_label(
                &source.description,
                &source.node_nick,
                &source.device_id,
                &source.active_port,
                &source.icon_name,
                &source.bus,
                &state.card_ports,
            );
            let source_active_port_type = source
                .ports
                .iter()
                .find(|p| Some(&p.name) == source.active_port.as_ref())
                .and_then(|p| p.port_type.as_deref());
            let effective_port_type = match card.bus.as_deref() {
                Some("pci") => source_active_port_type,
                _ => None,
            };
            let source_device_type = pactl::compute_device_type(
                card.form_factor.as_deref(),
                card.icon_name.as_deref(),
                source_active_port_type,
                true,
            );
            let source_connection_type =
                pactl::compute_connection_type(card.bus.as_deref(), effective_port_type);
            entity::audio::AudioCardSource {
                source_name: source.name.clone(),
                name: label,
                volume: source.volume_percent,
                muted: source.muted,
                default: state.default_input.as_deref() == Some(&source.name),
                active_port: source.active_port.clone(),
                ports: source
                    .ports
                    .iter()
                    .map(|p| entity::audio::AudioPort {
                        name: p.name.clone(),
                        description: p.description.clone(),
                        available: p.available,
                    })
                    .collect(),
                device_type: source_device_type,
                connection_type: source_connection_type,
            }
        })
        .collect();

    entity::audio::AudioCard {
        name: card.description.clone(),
        active_profile: card.active_profile.clone(),
        profiles: card
            .profiles
            .iter()
            .map(|p| entity::audio::AudioCardProfile {
                name: p.name.clone(),
                description: p.description.clone(),
                available: p.available,
            })
            .collect(),
        sinks: card_sinks,
        sources: card_sources,
        device_type: card_device_type,
        connection_type: card_connection_type,
    }
}

/// Match a sink to a card by comparing name patterns.
///
/// Card name `alsa_card.pci-0000_00_1f.3` maps to sinks starting with
/// `alsa_output.pci-0000_00_1f.3`. Similarly `bluez_card.XX` maps to
/// `bluez_output.XX`.
fn sink_matches_card(sink: &SinkInfo, card_name: &str) -> bool {
    if let Some(suffix) = card_name.strip_prefix("alsa_card.") {
        sink.name.starts_with(&format!("alsa_output.{suffix}"))
    } else if let Some(suffix) = card_name.strip_prefix("bluez_card.") {
        sink.name.starts_with(&format!("bluez_output.{suffix}"))
    } else if let Some(pos) = card_name.find("_card.") {
        let prefix = &card_name[..pos];
        let suffix = &card_name[pos + "_card.".len()..];
        sink.name.starts_with(&format!("{prefix}_output.{suffix}"))
    } else {
        false
    }
}

/// Match a source to a card by comparing name patterns.
fn source_matches_card(source: &SourceInfo, card_name: &str) -> bool {
    if let Some(suffix) = card_name.strip_prefix("alsa_card.") {
        source.name.starts_with(&format!("alsa_input.{suffix}"))
    } else if let Some(suffix) = card_name.strip_prefix("bluez_card.") {
        source.name.starts_with(&format!("bluez_input.{suffix}"))
    } else if let Some(pos) = card_name.find("_card.") {
        let prefix = &card_name[..pos];
        let suffix = &card_name[pos + "_card.".len()..];
        source.name.starts_with(&format!("{prefix}_input.{suffix}"))
    } else {
        false
    }
}

/// Monitor pactl events and reload state when audio devices change.
async fn monitor_events(
    mut rx: tokio::sync::mpsc::Receiver<AudioEvent>,
    state: Arc<StdMutex<AudioState>>,
    notifier: EntityNotifier,
) {
    while let Some(event) = rx.recv().await {
        debug!("[audio] Received event: {event:?}");

        let card_ports = pactl::get_card_port_info().await.unwrap_or_default();
        lock_or_recover(&state).card_ports = card_ports.clone();

        match event {
            AudioEvent::Sink | AudioEvent::Server => {
                reload_sinks(&state, &card_ports).await;
            }
            AudioEvent::Source => {
                reload_sources(&state, &card_ports).await;
            }
            AudioEvent::Card => {
                reload_sinks(&state, &card_ports).await;
                reload_sources(&state, &card_ports).await;
                reload_cards(&state).await;
            }
        }

        notifier.notify();
    }

    warn!("[audio] Event monitor stopped");
}

/// Live updates for the wpctl backend. `pw-dump --monitor` emits a burst of
/// lines per PipeWire change; each burst triggers one authoritative
/// `wpctl status` re-snapshot. Events carry no state themselves.
async fn monitor_native_events(
    mut rx: tokio::sync::mpsc::Receiver<()>,
    state: Arc<StdMutex<AudioState>>,
    notifier: EntityNotifier,
) {
    let mut restore_virtuals = false;
    loop {
        let native = lock_or_recover(&state).native.clone();
        if native.as_ref().is_some_and(|n| n.is_failed()) {
            {
                let mut s = lock_or_recover(&state);
                restore_virtuals = true;
                s.virtual_devices.clear();
                s.presets.reset_session();
                s.graph = Default::default();
                s.input_devices.clear();
                s.output_devices.clear();
                s.available = false;
            }
            notifier.notify();
            // Retry only after a failed connection, never poll a healthy registry.
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            match pipewire_backend::NativeBackend::start() {
                Ok(next) => {
                    match next.subscribe_changes() {
                        Ok(events) => rx = events,
                        Err(e) => {
                            warn!("[audio] resubscribe failed: {e}");
                            continue;
                        }
                    }
                    let mut s = lock_or_recover(&state);
                    s.native = Some(Arc::new(next));
                    s.available = true;
                }
                Err(e) => warn!("[audio] reconnect failed: {e}"),
            };
            continue;
        }
        if rx.recv().await.is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        // Coalesce the rest of the burst. The native snapshot mirror is
        // already current when the event fires; this only re-reads it into
        // the plugin state, so coalescing costs nothing in freshness.
        while rx.try_recv().is_ok() {}

        if restore_virtuals
            && native
                .as_ref()
                .is_some_and(|n| n.is_ready() && !n.is_failed())
        {
            reconcile_virtual_devices_native(&state);
            restore_virtuals = false;
        }
        if let Err(e) = reload_all(&state).await {
            warn!("[audio] native snapshot after change failed: {e}");
            continue;
        }
        notifier.notify();
    }

    warn!("[audio] native change monitor stopped");
}

async fn monitor_wpctl_events(
    mut rx: tokio::sync::mpsc::Receiver<()>,
    state: Arc<StdMutex<AudioState>>,
    notifier: EntityNotifier,
) {
    while rx.recv().await.is_some() {
        // Coalesce the rest of the current burst so a single change triggers
        // one snapshot, not one per dump line.
        while rx.try_recv().is_ok() {}

        if let Err(e) = reload_all(&state).await {
            warn!("[audio] wpctl snapshot after change failed: {e}");
            continue;
        }
        notifier.notify();
    }

    warn!("[audio] wpctl change monitor stopped");
}

/// Entry point for the daemon binary.
pub fn run() -> anyhow::Result<()> {
    PluginRunner::new(
        "audio",
        &[entity::audio::ENTITY_TYPE, entity::audio::CARD_ENTITY_TYPE,entity::audio::GRAPH_ENTITY_TYPE,entity::audio::MIXER_ENTITY_TYPE],
    )
    .exclusive(&["set-profile"])
    .i18n(i18n(), "plugin-name", "plugin-description")
    .run(|notifier| async move {
        let (plugin, shared_state) = AudioPlugin::new().await?;
        let (is_available, backend) = {
            let state = lock_or_recover(&shared_state);
            (state.available, state.backend)
        };

        {
            let mirror=shared_state.clone();let updates=notifier.clone();
            spawn_monitored("pulse-mixer",async move { loop { let result=crate::mixer::monitor(|tracks|{let mut state=lock_or_recover(&mirror);if state.mixer!=tracks{state.mixer=tracks;drop(state);updates.notify();}}).await; if let Err(e)=result {debug!("[audio] mixer disconnected: {e}");} lock_or_recover(&mirror).mixer.clear();updates.notify();tokio::time::sleep(std::time::Duration::from_secs(5)).await; } });
        }
        if is_available {
            match backend {
                AudioBackend::Pactl => match pactl::subscribe_events() {
                    Ok(rx) => {
                        debug!("[audio] Started event subscription");
                        spawn_monitored("audio-monitor", async move {
                            monitor_events(rx, shared_state, notifier).await;
                            Ok(())
                        });
                    }
                    Err(e) => warn!("[audio] Failed to start event subscription: {e}"),
                },
                AudioBackend::Native => {
                    let native = lock_or_recover(&shared_state).native.clone();
                    match native {
                        Some(native) => match native.subscribe_changes() {
                            Ok(rx) => {
                                debug!("[audio] started native PipeWire change monitor");
                                spawn_monitored("native-monitor", async move {
                                    monitor_native_events(rx, shared_state, notifier).await;
                                    Ok(())
                                });
                            }
                            Err(e) => warn!("[audio] failed to subscribe native changes: {e}"),
                        },
                        None => {
                            warn!("[audio] native backend not ready; change monitor not started");
                        }
                    }
                }
                AudioBackend::Wpctl => match wpctl::subscribe_changes() {
                    Ok(rx) => {
                        debug!("[audio] Started wpctl change monitor");
                        spawn_monitored("wpctl-monitor", async move {
                            monitor_wpctl_events(rx, shared_state, notifier).await;
                            Ok(())
                        });
                    }
                    Err(e) => {
                        warn!(
                            "[audio] wpctl live change monitor unavailable ({e}); state will only refresh on actions"
                        );
                    }
                },
            }
        }

        Ok(plugin)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_device(id: &str, volume: f64, muted: bool) -> pactl::AudioDevice {
        pactl::AudioDevice {
            id: id.to_string(),
            name: format!("Device {id}"),
            device_type: "card".to_string(),
            connection_type: None,
            volume,
            muted,
        }
    }

    fn make_virtual_state(sink_name: &str, kind: VirtualDeviceKind) -> VirtualDeviceState {
        VirtualDeviceState {
            config: VirtualDeviceConfig {
                kind,
                sink_name: sink_name.to_string(),
                label: format!("Virtual {sink_name}"),
            },
            module_index: Some(42),
        }
    }

    fn make_plugin(state: AudioState) -> AudioPlugin {
        AudioPlugin {
            state: Arc::new(StdMutex::new(state)),
        }
    }

    fn decode_audio_device(entity: &Entity) -> entity::audio::AudioDevice {
        serde_json::from_value(entity.data.clone()).expect("expected value")
    }

    #[tokio::test]
    #[ignore = "requires private PipeWire server and waft_probe_mic"]
    async fn private_microphone_mute_roundtrip() {
        assert_eq!(
            std::env::var("PIPEWIRE_REMOTE").as_deref(),
            Ok("waft-test-pipewire")
        );
        let (plugin, state) = AudioPlugin::new().await.expect("audio plugin");
        let microphone = "waft_probe_mic";
        let muted = || {
            lock_or_recover(&state)
                .input_devices
                .iter()
                .find(|d| d.id == microphone)
                .expect("test microphone")
                .muted
        };
        let initial = muted();
        for expected in [!initial, initial] {
            plugin
                .handle_action(
                    Urn::new("audio", entity::audio::ENTITY_TYPE, microphone),
                    "toggle-mute".into(),
                    serde_json::Value::Null,
                )
                .await
                .expect("private microphone mute roundtrip");
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    reload_all(&state).await.expect("private microphone mute roundtrip");
                    if muted() == expected {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("mute change observed from PipeWire");
        }
    }

    /// Run only against an isolated server containing the dedicated test sinks.
    #[tokio::test]
    #[ignore = "requires isolated PipeWire + WirePlumber and waft_probe_a/b test sinks"]
    async fn private_patchbay_routes_and_default() {
        assert_eq!(
            std::env::var("PIPEWIRE_REMOTE").as_deref(),
            Ok("waft-test-pipewire")
        );
        let (plugin, state) = AudioPlugin::new().await.expect("plugin");
        let graph = lock_or_recover(&state).graph.clone();
        let port = |node: &str, output| {
            graph
                .ports
                .iter()
                .find(|p| p.node == node && p.output == output && p.channel == "FL")
                .expect("fixture port")
                .serial
        };
        let pair = (port("waft_probe_a", true), port("waft_probe_b", false));
        let graph_urn = Urn::new("audio", entity::audio::GRAPH_ENTITY_TYPE, "live");
        let edit = serde_json::json!({"output":pair.0,"input":pair.1});
        for (action, connected) in [("connect", true), ("disconnect", false)] {
            plugin
                .handle_action(graph_urn.clone(), action.into(), edit.clone())
                .await
                .expect("edit");
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    reload_all(&state).await.expect("private patchbay routes and default");
                    if lock_or_recover(&state).graph.cables.contains(&pair) == connected {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("registry confirms cable edit");
            if connected {
                plugin
                    .handle_action(
                        graph_urn.clone(),
                        "save-preset".into(),
                        serde_json::json!({"name":"virtual endpoints"}),
                    )
                    .await
                    .expect("private patchbay routes and default");
            }
        }
        plugin
            .handle_action(
                graph_urn.clone(),
                "apply-preset".into(),
                serde_json::json!({"name":"virtual endpoints"}),
            )
            .await
            .expect("private patchbay routes and default");
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                reload_all(&state).await.expect("private patchbay routes and default");
                if lock_or_recover(&state).graph.cables.contains(&pair) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("ordinary preset restored a virtual endpoint pair");
        plugin
            .handle_action(
                graph_urn,
                "delete-preset".into(),
                serde_json::json!({"name":"virtual endpoints"}),
            )
            .await
            .expect("private patchbay routes and default");
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                reload_all(&state).await.expect("private patchbay routes and default");
                if !lock_or_recover(&state).graph.cables.contains(&pair) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("deleting released managed cable");
        for node in ["waft_probe_a", "waft_probe_b"] {
            plugin
                .handle_action(
                    Urn::new("audio", entity::audio::ENTITY_TYPE, node),
                    "set-default".into(),
                    serde_json::json!({}),
                )
                .await
                .expect("private patchbay routes and default");
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    reload_all(&state).await.expect("private patchbay routes and default");
                    if lock_or_recover(&state).default_output.as_deref() == Some(node) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("WirePlumber confirms effective default");
        }
    }

    #[test]
    fn virtual_output_device_gets_real_volume_and_flags() {
        let plugin = make_plugin(AudioState {
            available: true,
            output_devices: vec![make_device("waft_my_sink", 0.42, true)],
            virtual_devices: vec![make_virtual_state(
                "waft_my_sink",
                VirtualDeviceKind::Output,
            )],
            ..Default::default()
        });

        let entities = plugin.get_entities();
        let audio_entities: Vec<_> = entities
            .iter()
            .filter(|e| e.entity_type == entity::audio::ENTITY_TYPE)
            .collect();

        assert_eq!(
            audio_entities.len(),
            1,
            "should emit exactly one entity for the virtual device"
        );

        let data = decode_audio_device(audio_entities[0]);
        assert!(data.virtual_device, "virtual_device flag should be true");
        assert_eq!(data.sink_name, Some("waft_my_sink".to_string()));
        assert!(
            (data.volume - 0.42).abs() < 0.001,
            "volume should be real value from pactl, not hardcoded 1.0"
        );
        assert!(
            data.muted,
            "muted should be real value from pactl, not hardcoded false"
        );
    }

    #[test]
    fn virtual_input_device_gets_real_volume_and_flags() {
        let plugin = make_plugin(AudioState {
            available: true,
            input_devices: vec![make_device("waft_my_source.monitor", 0.65, false)],
            virtual_devices: vec![make_virtual_state(
                "waft_my_source",
                VirtualDeviceKind::Input,
            )],
            ..Default::default()
        });

        let entities = plugin.get_entities();
        let audio_entities: Vec<_> = entities
            .iter()
            .filter(|e| e.entity_type == entity::audio::ENTITY_TYPE)
            .collect();

        assert_eq!(audio_entities.len(), 1);

        let data = decode_audio_device(audio_entities[0]);
        assert!(data.virtual_device);
        assert_eq!(data.sink_name, Some("waft_my_source".to_string()));
        assert!((data.volume - 0.65).abs() < 0.001);
        assert!(!data.muted);
        assert_eq!(data.kind, entity::audio::AudioDeviceKind::Input);
    }

    #[test]
    fn regular_device_not_marked_virtual() {
        let plugin = make_plugin(AudioState {
            available: true,
            output_devices: vec![make_device("alsa_output.pci-0000", 0.8, false)],
            virtual_devices: vec![make_virtual_state(
                "waft_unrelated",
                VirtualDeviceKind::Output,
            )],
            ..Default::default()
        });

        let entities = plugin.get_entities();
        let audio_entities: Vec<_> = entities
            .iter()
            .filter(|e| e.entity_type == entity::audio::ENTITY_TYPE)
            .collect();

        assert_eq!(audio_entities.len(), 1);

        let data = decode_audio_device(audio_entities[0]);
        assert!(
            !data.virtual_device,
            "regular device should not be marked virtual"
        );
        assert_eq!(
            data.sink_name, None,
            "regular device should have no sink_name"
        );
    }

    #[test]
    fn no_duplicate_entities_for_virtual_device() {
        let plugin = make_plugin(AudioState {
            available: true,
            output_devices: vec![
                make_device("alsa_output.pci-0000", 0.5, false),
                make_device("waft_my_sink", 0.7, true),
            ],
            virtual_devices: vec![make_virtual_state(
                "waft_my_sink",
                VirtualDeviceKind::Output,
            )],
            ..Default::default()
        });

        let entities = plugin.get_entities();
        let audio_entities: Vec<_> = entities
            .iter()
            .filter(|e| e.entity_type == entity::audio::ENTITY_TYPE)
            .collect();

        // Should be exactly 2: one regular + one virtual (not 3 with duplicate)
        assert_eq!(audio_entities.len(), 2);

        let urns: Vec<_> = audio_entities.iter().map(|e| e.urn.to_string()).collect();
        let unique_urns: std::collections::HashSet<_> = urns.iter().collect();
        assert_eq!(
            urns.len(),
            unique_urns.len(),
            "all URNs should be unique (no duplicates)"
        );
    }

    #[test]
    fn mixed_real_and_virtual_devices() {
        let plugin = make_plugin(AudioState {
            available: true,
            output_devices: vec![
                make_device("alsa_output.pci-0000", 0.5, false),
                make_device("waft_virtual_out", 0.3, true),
            ],
            input_devices: vec![
                make_device("alsa_input.pci-0000", 0.9, false),
                make_device("waft_virtual_in.monitor", 0.1, true),
            ],
            virtual_devices: vec![
                make_virtual_state("waft_virtual_out", VirtualDeviceKind::Output),
                make_virtual_state("waft_virtual_in", VirtualDeviceKind::Input),
            ],
            ..Default::default()
        });

        let entities = plugin.get_entities();
        let audio_entities: Vec<_> = entities
            .iter()
            .filter(|e| e.entity_type == entity::audio::ENTITY_TYPE)
            .collect();

        assert_eq!(audio_entities.len(), 4, "2 outputs + 2 inputs");

        let virtual_count = audio_entities
            .iter()
            .filter(|e| decode_audio_device(e).virtual_device)
            .count();
        assert_eq!(virtual_count, 2, "exactly 2 virtual devices");

        let non_virtual_count = audio_entities
            .iter()
            .filter(|e| !decode_audio_device(e).virtual_device)
            .count();
        assert_eq!(non_virtual_count, 2, "exactly 2 non-virtual devices");
    }

    #[test]
    fn duplex_virtual_device_emits_both_halves() {
        let plugin = make_plugin(AudioState {
            available: true,
            output_devices: vec![make_device("waft_duplex", 0.4, false)],
            input_devices: vec![make_device("waft_duplex.monitor", 0.6, true)],
            virtual_devices: vec![make_virtual_state("waft_duplex", VirtualDeviceKind::Duplex)],
            ..Default::default()
        });

        let entities = plugin.get_entities();
        let audio_entities: Vec<_> = entities
            .iter()
            .filter(|e| e.entity_type == entity::audio::ENTITY_TYPE)
            .collect();
        assert_eq!(audio_entities.len(), 2);
        assert!(
            audio_entities
                .iter()
                .all(|e| decode_audio_device(e).virtual_device)
        );
    }

    #[test]
    fn source_filter_hides_unmanaged_monitor_sources() {
        let source = SourceInfo {
            name: "alsa_output.pci-0000.monitor".to_string(),
            description: "Monitor".to_string(),
            volume_percent: 0.5,
            muted: false,
            default: false,
            icon_name: None,
            bus: None,
            node_nick: None,
            device_id: None,
            form_factor: None,
            active_port: None,
            active_port_available: None,
            ports: vec![],
        };
        assert!(!source_allowed_in_waft(&source, &[]));
    }

    #[test]
    fn source_filter_keeps_managed_monitor_sources_for_input_and_duplex() {
        let source = SourceInfo {
            name: "waft_virtual.monitor".to_string(),
            description: "Monitor".to_string(),
            volume_percent: 0.5,
            muted: false,
            default: false,
            icon_name: None,
            bus: None,
            node_nick: None,
            device_id: None,
            form_factor: None,
            active_port: None,
            active_port_available: None,
            ports: vec![],
        };
        let input_devices = vec![make_virtual_state("waft_virtual", VirtualDeviceKind::Input)];
        let duplex_devices = vec![make_virtual_state(
            "waft_virtual",
            VirtualDeviceKind::Duplex,
        )];
        assert!(source_allowed_in_waft(&source, &input_devices));
        assert!(source_allowed_in_waft(&source, &duplex_devices));
    }

    #[test]
    fn unavailable_audio_returns_empty() {
        let plugin = make_plugin(AudioState {
            available: false,
            output_devices: vec![make_device("waft_sink", 0.5, false)],
            virtual_devices: vec![make_virtual_state("waft_sink", VirtualDeviceKind::Output)],
            ..Default::default()
        });

        assert!(plugin.get_entities().is_empty());
    }

    // Live integration check: runs only where a working PipeWire session with
    // wpctl exists; skips elsewhere (CI). Exercises the exact mapping the
    // wpctl change monitor runs after every observed PipeWire change.
    #[tokio::test]
    async fn wpctl_reload_populates_devices_when_pipewire_session_present() {
        let live = tokio::process::Command::new("wpctl")
            .arg("status")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);
        if !live {
            eprintln!("wpctl session unavailable; skipping live reload test");
            return;
        }

        let state = Arc::new(StdMutex::new(AudioState {
            backend: AudioBackend::Wpctl,
            available: true,
            ..Default::default()
        }));
        reload_all(&state).await.expect("wpctl reload succeeds");

        let s = lock_or_recover(&state);
        assert!(
            !s.output_devices.is_empty(),
            "wpctl snapshot should list output devices"
        );
    }
}
