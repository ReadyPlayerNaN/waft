//! Native PipeWire backend for the audio plugin (stage 1 of the
//! audio-native-backend plan): a dedicated PipeWire mainloop thread mirrors
//! sink/source state (devices, volume, mute, defaults) into a shared
//! snapshot the tokio side reads without crossing into the mainloop.
//!
//! Threading model: all PipeWire objects live on the backend thread. The
//! tokio side only reads the mutex-guarded snapshot mirror and sends quit
//! signals through the PipeWire channel. Commands (stage 3+) will use the
//! same channel path, executed on the mainloop thread.
//!
//! Volume semantics: PipeWire `Props.volume`/`channelVolumes` are linear;
//! the CLI backends publish the tools' cubic user scale. The conversion is
//! applied here so entity values and slider feel stay identical across
//! backends.

// The PipeWire/SPA pod boundary is unavoidably unsafe: libspa's pod builder
// and reader primitives are FFI (`unsafe fn`). The unsafe surface is confined
// to this module; every raw-byte reader/writer here is round-trip unit-tested
// (build -> parse) and the live path is verified against a real session.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use anyhow::{Context, anyhow};
use pipewire as pw;
use pw::metadata::{Metadata, MetadataListener};
use pw::node::{Node, NodeListener};
use pw::spa::param::ParamType;
use pw::spa::pod::Pod;
use pw::spa::utils::SpaTypes;
use pw::types::ObjectType;

use crate::pactl::{self, AudioDevice};

/// Snapshot shape mirroring the wpctl snapshot the daemon bin already maps,
/// so backend integration stays a one-to-one translation.
#[derive(Debug, Clone, Default)]
pub struct NativeSnapshot {
    pub sinks: Vec<AudioDevice>,
    pub sources: Vec<AudioDevice>,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// Classify a `media.class` node prop into `Some(is_output)`.
/// Nodes that are not plain sinks/sources (cards, internal, duplex) are None.
pub fn classify_media_class(media_class: Option<&str>) -> Option<bool> {
    match media_class? {
        "Audio/Sink" => Some(true),
        "Audio/Source" => Some(false),
        _ => None,
    }
}

/// Extract a device name from a metadata default value
/// (`{"name": "alsa_output..."}` or a bare JSON string).
pub fn default_value_name(value: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(value).ok()?;
    match parsed {
        serde_json::Value::Object(map) => map
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        serde_json::Value::String(name) => Some(name),
        _ => None,
    }
}

/// PipeWire linear volume (0..1) -> cubic user scale used by wpctl/pactl
/// so entity values and slider feel are identical across backends.
pub fn ui_volume_from_linear(linear: f32) -> f64 {
    let linear = f64::from(linear.clamp(0.0, 1.0));
    let cubic = linear.cbrt();
    if cubic.is_finite() {
        cubic
    } else {
        0.0
    }
}

/// Inverse of [`ui_volume_from_linear`] (stage 3 command path).
pub fn linear_from_ui(ui: f64) -> f32 {
    let clamped = ui.clamp(0.0, 1.0);
    (clamped * clamped * clamped) as f32
}

/// Read a fixed-size `Float` pod body. Layout: 8-byte pod header + f32.
fn pod_f32(pod: &Pod) -> Option<f32> {
    if pod.type_() != SpaTypes::Float {
        return None;
    }
    let bytes = pod.as_bytes();
    if bytes.len() < 12 {
        return None;
    }
    let raw: [u8; 4] = bytes[8..12].try_into().ok()?;
    Some(f32::from_ne_bytes(raw))
}

/// Read a fixed-size `Bool` pod body. Layout: 8-byte pod header + u8.
fn pod_bool(pod: &Pod) -> Option<bool> {
    if pod.type_() != SpaTypes::Bool {
        return None;
    }
    let bytes = pod.as_bytes();
    if bytes.len() < 9 {
        return None;
    }
    Some(bytes[8] != 0)
}

/// Read an `Array` pod of floats. Layout: 8-byte pod header, 8-byte array
/// body header (child size + child type), then `n` packed floats.
fn pod_f32_array(pod: &Pod) -> Option<Vec<f32>> {
    if pod.type_() != SpaTypes::Array {
        return None;
    }
    let bytes = pod.as_bytes();
    if bytes.len() < 16 {
        return None;
    }
    let count = (bytes.len() - 16) / 4;
    Some(
        (0..count)
            .map(|i| {
                let raw: [u8; 4] = bytes[16 + i * 4..20 + i * 4].try_into().expect("slice index");
                f32::from_ne_bytes(raw)
            })
            .collect(),
    )
}

/// Parsed volume/mute subset of a node `Props` param pod.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PropsParam {
    pub linear_volume: Option<f32>,
    pub muted: Option<bool>,
    /// Length of `channelVolumes`, when the array was present.
    pub channel_count: Option<u32>,
}

/// Parse a node `Props` param pod (`SpaTypes::ObjectParamProps`).
pub fn parse_props_pod(pod: &Pod) -> PropsParam {
    if pod.type_() != SpaTypes::Object {
        return PropsParam::default();
    }
    let Ok(object) = pod.as_object() else {
        return PropsParam::default();
    };
    if object.type_() != SpaTypes::ObjectParamProps {
        return PropsParam::default();
    }
    let mut out = PropsParam::default();
    for prop in object.props() {
        match prop.key().0 {
            key if key == pw::spa::sys::SPA_PROP_volume => {
                // Fallback only: on ALSA adapter nodes this scalar stays 1.0
                // while the actual per-channel gains live in channelVolumes.
                if out.linear_volume.is_none() {
                    out.linear_volume = pod_f32(prop.value());
                }
            }
            key if key == pw::spa::sys::SPA_PROP_mute => {
                out.muted = pod_bool(prop.value());
            }
            key if key == pw::spa::sys::SPA_PROP_channelVolumes => {
                // Authoritative on ALSA adapter nodes (the `volume` scalar
                // stays 1.0 there); wpctl displays the cubic root of the
                // per-channel mean.
                if let Some(channels) = pod_f32_array(prop.value()) {
                    out.channel_count = Some(channels.len() as u32);
                    if !channels.is_empty() {
                        let mean = channels.iter().sum::<f32>() / channels.len() as f32;
                        out.linear_volume = Some(mean);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// A command for the native backend's mainloop thread.
#[derive(Debug, Clone, PartialEq)]
pub enum NativeCommand {
    /// Set a sink/source volume; `ui_volume` is on the cubic user scale
    /// (identical to wpctl percentages).
    SetVolume { node_name: String, ui_volume: f64 },
    /// Mute or unmute a sink/source.
    SetMute { node_name: String, muted: bool },
    /// Make a node the session default (WirePlumber default metadata).
    SetDefault { node_name: String, is_output: bool },
}

/// Serialize a node `Props` param object setting `mute` and `channelVolumes`
/// (every channel set to `linear`). Raw SPA pod bytes: header, object frame
/// with subtype `SPA_TYPE_OBJECT_Props` / id `SPA_PARAM_Props`.
fn build_props_pod(muted: Option<bool>, linear: Option<f32>, channel_count: u32) -> Vec<u8> {
    use std::mem::MaybeUninit;

    let channels = channel_count.max(1);
    let mut data = Vec::with_capacity(128);
    let mut builder = pw::spa::pod::builder::Builder::new(&mut data);
    let mut frame = MaybeUninit::uninit();
    // SAFETY: the frame is popped before `data` is read.
    unsafe {
        builder
            .push_object(&mut frame, pw::spa::sys::SPA_TYPE_OBJECT_Props, pw::spa::sys::SPA_PARAM_Props)
            .expect("push object frame");
    }
    if let Some(muted) = muted {
        builder
            .add_prop(pw::spa::sys::SPA_PROP_mute, 0)
            .expect("add mute prop");
        builder.add_bool(muted).expect("add mute value");
    }
    if let Some(linear) = linear {
        builder
            .add_prop(pw::spa::sys::SPA_PROP_channelVolumes, 0)
            .expect("add channelVolumes prop");
        let values = vec![linear; channels as usize];
        // SAFETY: `values` is a contiguous f32 slice matching the declared
        // child size/type.
        unsafe {
            builder
                .add_array(
                    4,
                    pw::spa::sys::SPA_TYPE_Float,
                    channels,
                    values.as_ptr().cast(),
                )
                .expect("add channelVolumes array");
        }
    }
    // SAFETY: pushed above, initialized by push_object, and not moved since.
    unsafe {
        // SAFETY: frame was initialized by push_object.
        builder.pop(frame.assume_init_mut());
    }
    data
}

// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

/// Per-node state maintained on the PipeWire thread.
#[derive(Debug, Clone)]
struct NodeState {
    name: String,
    is_output: bool,
    device: AudioDevice,
    /// Current `channelVolumes` length, used when writing volumes back.
    channel_count: u32,
}

#[derive(Debug, Default, Clone)]
struct Defaults {
    sink: Option<String>,
    source: Option<String>,
}

/// Handle to the running native backend. `snapshot()` never blocks on the
/// PipeWire mainloop; it reads the mirrored state.
pub struct NativeBackend {
    shared: Arc<Mutex<NativeSnapshot>>,
    ready: Arc<Mutex<bool>>,
    failed: Arc<Mutex<bool>>,
    change_tx: Arc<Mutex<Option<tokio::sync::mpsc::Sender<()>>>>,
    cmd_tx: pw::channel::Sender<NativeCommand>,
    quit_tx: pw::channel::Sender<()>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl NativeBackend {
    /// Start the backend thread. Fails when the PipeWire socket is not
    /// reachable (PulseAudio-only systems, headless CI) so the daemon can
    /// fall back to the CLI backends.
    pub fn start() -> anyhow::Result<Self> {
        pw::init();

        let shared = Arc::new(Mutex::new(NativeSnapshot::default()));
        let ready = Arc::new(Mutex::new(false));
        let failed = Arc::new(Mutex::new(false));
        let change_tx: Arc<Mutex<Option<tokio::sync::mpsc::Sender<()>>>> =
            Arc::new(Mutex::new(None));
        let (cmd_tx, cmd_rx) = pw::channel::channel::<NativeCommand>();
        let (quit_tx, quit_rx) = pw::channel::channel::<()>();

        let shared_t = Arc::clone(&shared);
        let ready_t = Arc::clone(&ready);
        let failed_main = Arc::clone(&failed);
        let change_t = Arc::clone(&change_tx);
        let cmd_rx = cmd_rx;
        let failed_err = Arc::clone(&failed);
        let join = std::thread::Builder::new()
            .name("waft-audio-pipewire".to_string())
            .spawn(move || {
                if let Err(e) = run_mainloop(&shared_t, &ready_t, &failed_main, &change_t, cmd_rx, quit_rx) {
                    log::error!("[audio-native] mainloop thread failed: {e:#}");
                    // The thread failed outside the connect error path;
                    // mark it so the selector falls back.
                    if let Ok(mut failed) = failed_err.lock() {
                        *failed = true;
                    }
                }
            })
            .context("spawn pipewire backend thread")?;

        Ok(Self {
            shared,
            ready,
            failed,
            change_tx,
            cmd_tx,
            quit_tx,
            join: Some(join),
        })
    }

    /// True once the initial registry round-trip completed and the snapshot
    /// reflects the full initial device set.
    pub fn is_ready(&self) -> bool {
        self.ready.lock().map(|ready| *ready).unwrap_or(false)
    }

    /// True when the backend thread failed (backend unusable; fall back).
    pub fn is_failed(&self) -> bool {
        self.failed.lock().map(|failed| *failed).unwrap_or(false)
    }

    /// Send a command to the mainloop thread (executed there against the
    /// bound proxies/metadata). Fire-and-forget: confirmation arrives as a
    /// param push -> change event -> notify.
    pub fn send_command(&self, command: NativeCommand) -> anyhow::Result<()> {
        self.cmd_tx
            .send(command)
            .map_err(|_| anyhow!("native backend command channel closed"))
    }

    /// Subscribe to change notifications. One event per change burst; the
    /// snapshot mirror is already updated before the event is sent, so the
    /// consumer only needs to re-read `snapshot()` (or re-publish entities)
    /// and notify. Only the latest subscription receives events.
    pub fn subscribe_changes(
        &self,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<()>> {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let mut slot = self
            .change_tx
            .lock()
            .map_err(|poisoned| anyhow!("change sender state poisoned: {poisoned}"))?;
        if slot.is_some() {
            log::warn!("[audio-native] replacing an existing change subscription");
        }
        *slot = Some(tx);
        Ok(rx)
    }

    /// Read the mirrored snapshot. Empty until [`Self::is_ready`].
    pub fn snapshot(&self) -> NativeSnapshot {
        self.shared.lock().map(|snapshot| snapshot.clone()).unwrap_or_else(|poisoned| {
            log::error!("[audio-native] snapshot state poisoned: {poisoned}");
            NativeSnapshot::default()
        })
    }
}

impl Drop for NativeBackend {
    fn drop(&mut self) {
        // Wake the mainloop so the thread observes shutdown; a hung join
        // would silently leak the audio state mirror (prevent-silent-hangs).
        if self.quit_tx.send(()).is_err() {
            log::warn!("[audio-native] quit channel already closed");
        }
        if let Some(join) = self.join.take()
            && join.join().is_err()
        {
            log::error!("[audio-native] backend thread panicked");
        }
    }
}

/// Rebuild the shared snapshot from the thread-local node map and emit a
/// coalesced change event.
fn publish(
    shared: &Mutex<NativeSnapshot>,
    nodes: &HashMap<u32, NodeState>,
    defaults: &Defaults,
    change_tx: &Mutex<Option<tokio::sync::mpsc::Sender<()>>>,
) {
    let mut sinks: Vec<AudioDevice> = nodes
        .values()
        .filter(|state| state.is_output)
        .map(|state| state.device.clone())
        .collect();
    let mut sources: Vec<AudioDevice> = nodes
        .values()
        .filter(|state| !state.is_output)
        .map(|state| state.device.clone())
        .collect();
    // Stable ordering: entities must not shuffle across updates.
    sinks.sort_by(|a, b| a.id.cmp(&b.id));
    sources.sort_by(|a, b| a.id.cmp(&b.id));

    match shared.lock() {
        Ok(mut snapshot) => {
            snapshot.sinks = sinks;
            snapshot.sources = sources;
            snapshot.default_sink = defaults.sink.clone();
            snapshot.default_source = defaults.source.clone();
        }
        Err(poisoned) => {
            log::error!("[audio-native] snapshot state poisoned: {poisoned}");
        }
    }
    emit_change(change_tx);
}

/// Send one change event; drops it when the consumer has not caught up yet
/// (the snapshot mirror is already current, so a dropped event only means
/// the consumer observes the latest state on the next delivered event).
fn emit_change(change_tx: &Mutex<Option<tokio::sync::mpsc::Sender<()>>>) {
    let Ok(slot) = change_tx.lock() else {
        return;
    };
    let Some(tx) = slot.as_ref() else {
        return;
    };
    if let Err(e) = tx.try_send(()) {
        match e {
            tokio::sync::mpsc::error::TrySendError::Full(()) => {}
            tokio::sync::mpsc::error::TrySendError::Closed(()) => {
                log::warn!("[audio-native] change channel closed; consumer gone");
            }
        }
    }
}

/// Update identity fields from node props. `is_output` comes from a
/// present `media.class`; the caller decides eviction, not this function.
fn apply_identity(
    state: &mut NodeState,
    is_output: bool,
    props: &pw::spa::utils::dict::DictRef,
    global_id: u32,
) {
    let name = props
        .get("node.name")
        .map(str::to_string)
        .unwrap_or_else(|| format!("node-{global_id}"));
    let description = props.get("node.description").map(str::to_string);
    let nick = props.get("node.nick").map(str::to_string);
    let device_id = props.get("device.id").map(str::to_string);
    let icon_name = props.get("device.icon_name").map(str::to_string);
    let bus = props.get("device.bus").map(str::to_string);
    let form_factor = props.get("device.form_factor").map(str::to_string);

    let device_type = pactl::compute_device_type(
        form_factor.as_deref(),
        icon_name.as_deref(),
        None, // active port type arrives with device routes (stage 4)
        !is_output,
    );
    let connection_type = pactl::compute_connection_type(bus.as_deref(), None);
    let description = description.unwrap_or_else(|| name.clone());
    let no_port: Option<String> = None;
    let label = pactl::compute_label(
        &description,
        &nick,
        &device_id,
        &no_port,
        &icon_name,
        &bus,
        &HashMap::new(),
    );

    state.name = name;
    state.is_output = is_output;
    state.device.name = label;
    state.device.device_type = device_type;
    state.device.connection_type = connection_type;
}



fn run_mainloop(
    shared: &Arc<Mutex<NativeSnapshot>>,
    ready: &Arc<Mutex<bool>>,
    failed: &Arc<Mutex<bool>>,
    change_tx: &Arc<Mutex<Option<tokio::sync::mpsc::Sender<()>>>>,
    cmd_rx: pw::channel::Receiver<NativeCommand>,
    quit_rx: pw::channel::Receiver<()>,
) -> anyhow::Result<()> {
    // Owned handles: the event closures require 'static captures.
    let shared = Arc::clone(shared);
    let ready = Arc::clone(ready);
    let failed = Arc::clone(failed);
    let change_tx = Arc::clone(change_tx);
    let main_loop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|e| anyhow!("pipewire: main loop unavailable: {e}"))?;
    let context = pw::context::ContextRc::new(&main_loop, None)
        .map_err(|e| anyhow!("pipewire: context unavailable: {e}"))?;
    let core = context
        .connect_rc(None)
        .map_err(|e| anyhow!("pipewire: core connect failed: {e}"))?;
    let registry = core
        .get_registry_rc()
        .map_err(|e| anyhow!("pipewire: registry unavailable: {e}"))?;

    let nodes: Rc<RefCell<HashMap<u32, NodeState>>> = Rc::new(RefCell::new(HashMap::new()));
    let defaults: Rc<RefCell<Defaults>> = Rc::new(RefCell::new(Defaults::default()));

    // Bound proxies and listeners, kept alive for the mainloop lifetime.
    // The global callbacks are `Fn`, so mutable registry-side state lives
    // in thread-local RefCells (single-threaded mainloop; pw-mon pattern).
    let proxies: Rc<RefCell<HashMap<u32, Node>>> = Rc::new(RefCell::new(HashMap::new()));
    let metadata_proxies: Rc<RefCell<Vec<Metadata>>> = Rc::new(RefCell::new(Vec::new()));
    let node_listeners: Rc<RefCell<Vec<NodeListener>>> = Rc::new(RefCell::new(Vec::new()));
    let metadata_listeners: Rc<RefCell<Vec<MetadataListener>>> =
        Rc::new(RefCell::new(Vec::new()));
    let metadata_seen: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    // Bound default-metadata proxy for the command handler (set-default).
    let default_metadata: Rc<RefCell<Option<Metadata>>> = Rc::new(RefCell::new(None));

    let nodes_registry_listener = {
        let registry_bind = registry.clone();
        let proxies = Rc::clone(&proxies);
        let node_listeners = Rc::clone(&node_listeners);
        registry.add_listener_local()
            .global({
                let nodes = Rc::clone(&nodes);
                let shared = Arc::clone(&shared);
                let defaults = Rc::clone(&defaults);
                let change_tx = Arc::clone(&change_tx);
                move |global| {
                    if global.type_ != ObjectType::Node {
                        return;
                    }
                    let Ok(node) = registry_bind.bind::<Node, _>(global) else {
                        log::warn!("[audio-native] failed to bind node {}", global.id);
                        return;
                    };
                    let global_id = global.id;
                    let nodes_info = Rc::clone(&nodes);
                    let shared_info = Arc::clone(&shared);
                    let defaults_info = Rc::clone(&defaults);
                    let change_info = Arc::clone(&change_tx);
                    let nodes_param = Rc::clone(&nodes);
                    let shared_param = Arc::clone(&shared);
                    let defaults_param = Rc::clone(&defaults);
                    let change_param = Arc::clone(&change_tx);
                    let listener = node
                        .add_listener_local()
                        .info(move |info| {
                            let Some(props) = info.props() else {
                                return;
                            };
                            let nodes = &nodes_info;
                            let shared = shared_info.as_ref();
                            let defaults = &defaults_info;
                            let change_tx = change_info.as_ref();
                            let mut guard = nodes.borrow_mut();
                            // Some info updates omit props entirely or carry
                            // no media.class (partial updates after param
                            // changes); they must never evict a known audio
                            // node - nodes leave only via global_remove.
                            let Some(is_output) =
                                classify_media_class(props.get("media.class"))
                            else {
                                return;
                            };
                            let state = guard
                                .entry(global_id)
                                .or_insert_with(|| NodeState {
                                    name: String::new(),
                                    is_output: false,
                                    device: AudioDevice {
                                        id: String::new(),
                                        name: String::new(),
                                        device_type: String::new(),
                                        connection_type: None,
                                        volume: 0.0,
                                        muted: false,
                                    },
                                    channel_count: 2,
                                });
                            apply_identity(state, is_output, props, global_id);
                            let name = state.name.clone();
                            state.device.id = name;
                            drop(guard);
                            publish(shared, &nodes.borrow(), &defaults.borrow(), change_tx);
                        })
                        .param(move |_seq, id, _index, _next, param| {
                            if id != ParamType::Props {
                                return;
                            }
                            let Some(param) = param else { return };
                            let parsed = parse_props_pod(param);
                            let nodes = &nodes_param;
                            let shared = shared_param.as_ref();
                            let defaults = &defaults_param;
                            let change_tx = change_param.as_ref();
                            let mut guard = nodes.borrow_mut();
                            let Some(state) = guard.get_mut(&global_id) else {
                                return;
                            };
                            if let Some(linear) = parsed.linear_volume {
                                state.device.volume = ui_volume_from_linear(linear);
                            }
                            if let Some(muted) = parsed.muted {
                                state.device.muted = muted;
                            }
                            if let Some(channels) = parsed.channel_count {
                                state.channel_count = channels;
                            }
                            drop(guard);
                            publish(shared, &nodes.borrow(), &defaults.borrow(), change_tx);
                        })
                        .register();
                    node_listeners.borrow_mut().push(listener);
                    // Initial params, then server-pushed changes.
                    node.subscribe_params(&[ParamType::Props]);
                    node.enum_params(1, Some(ParamType::Props), 0, u32::MAX);
                    proxies.borrow_mut().insert(global.id, node);
                }
            })
            .global_remove({
                let nodes = Rc::clone(&nodes);
                let shared = Arc::clone(&shared);
                let defaults = Rc::clone(&defaults);
                let change_tx = Arc::clone(&change_tx);
                move |id| {
                    if nodes.borrow_mut().remove(&id).is_some() {
                        publish(&shared, &nodes.borrow(), &defaults.borrow(), &change_tx);
                    }
                }
            })
            .register()
    };

    let metadata_registry_listener = {
        let registry_bind = registry.clone();
        let metadata_seen = Rc::clone(&metadata_seen);
        let default_metadata = Rc::clone(&default_metadata);
        let metadata_listeners = Rc::clone(&metadata_listeners);
        registry.add_listener_local()
            .global({
                let shared = Arc::clone(&shared);
                let nodes = Rc::clone(&nodes);
                let change_tx = Arc::clone(&change_tx);
                move |global| {
                    if global.type_ != ObjectType::Metadata || metadata_seen.get() {
                        return;
                    }
                    // Only the WirePlumber default metadata carries the
                    // default.audio.sink/source keys.
                    let Some(props) = global.props.as_ref() else {
                        return;
                    };
                    if props.get("metadata.name") != Some("default") {
                        return;
                    }
                    let Ok(metadata) = registry_bind.bind::<Metadata, _>(global) else {
                        log::warn!("[audio-native] failed to bind default metadata");
                        return;
                    };
                    metadata_seen.set(true);
                    let shared = Arc::clone(&shared);
                    let nodes = Rc::clone(&nodes);
                    let defaults = Rc::clone(&defaults);
                    let change_tx = Arc::clone(&change_tx);
                    let listener = metadata
                        .add_listener_local()
                        .property(move |_subject, key, _type, value| {
                            let Some(key) = key else { return 0 };
                            match key {
                                "default.audio.sink" => {
                                    defaults.borrow_mut().sink =
                                        value.and_then(default_value_name);
                                }
                                "default.audio.source" => {
                                    defaults.borrow_mut().source =
                                        value.and_then(default_value_name);
                                }
                                _ => return 0,
                            }
                            publish(&shared, &nodes.borrow(), &defaults.borrow(), &change_tx);
                            0
                        })
                        .register();
                    metadata_listeners.borrow_mut().push(listener);
                    *default_metadata.borrow_mut() = Some(metadata);
                }
            })
            .register()
    };

    // Readiness: sync the core after every listener is registered; the done
    // event carrying the sync's own AsyncSeq proves the initial registry
    // dump completed. The done event echoes PipeWire's internal sequence,
    // so compare against the raw value `sync()` returned.
    let pending_seq: Rc<Cell<i32>> = Rc::new(Cell::new(0));
    let core_listeners = {
        let ready = Arc::clone(&ready);
        let failed = Arc::clone(&failed);
        let pending_seq = Rc::clone(&pending_seq);
        vec![core
            .add_listener_local()
            .error(move |id, _seq, res, message| {
                log::error!("[audio-native] core error id:{id} res:{res}: {message}");
                if id == 0
                    && let Ok(mut failed) = failed.lock()
                {
                    *failed = true;
                }
            })
            .done(move |id, seq| {
                if id == 0 && seq.raw() == pending_seq.get()
                    && let Ok(mut is_ready) = ready.lock()
                {
                    *is_ready = true;
                }
            })
            .register()]
    };
    match core.sync(0) {
        Ok(pending) => pending_seq.set(pending.raw()),
        Err(e) => return Err(anyhow!("pipewire: core sync failed: {e}")),
    }

    // Command path: executed on the mainloop thread with access to the
    // bound proxies and the default metadata.
    let cmd_nodes = Rc::clone(&nodes);
    let cmd_proxies = Rc::clone(&proxies);
    let cmd_metadata = Rc::clone(&default_metadata);
    let loop_ = main_loop.loop_();
    let cmd_attached = cmd_rx.attach(loop_, move |command| {
        handle_command(command, &cmd_nodes, &cmd_proxies, &cmd_metadata);
    });

    // Quit path: the tokio side sends () and the mainloop stops.
    let main_loop_weak = main_loop.downgrade();
    let quit_attached = quit_rx.attach(loop_, move |()| {
        if let Some(main_loop) = main_loop_weak.upgrade() {
            main_loop.quit();
        }
    });

    main_loop.run();

    // Keep everything alive until the loop exits; dropping the listeners
    // earlier would unregister the backend's event callbacks.
    drop(cmd_attached);

    // Keep everything alive until the loop exits; dropping the listeners
    // earlier would unregister the backend's event callbacks.
    drop(quit_attached);
    drop(proxies);
    drop(metadata_proxies);
    drop(node_listeners);
    drop(metadata_listeners);
    drop(nodes_registry_listener);
    drop(metadata_registry_listener);
    drop(core_listeners);
    drop(failed);
    Ok(())
}

/// Execute one command on the mainloop thread.
fn handle_command(
    command: NativeCommand,
    nodes: &Rc<RefCell<HashMap<u32, NodeState>>>,
    proxies: &Rc<RefCell<HashMap<u32, Node>>>,
    default_metadata: &Rc<RefCell<Option<Metadata>>>,
) {
    match command {
        NativeCommand::SetVolume { node_name, ui_volume } => {
            let linear = linear_from_ui(ui_volume);
            let channel_count = nodes
                .borrow()
                .values()
                .find(|state| state.name == node_name)
                .map(|state| state.channel_count)
                .unwrap_or(2);
            let global_id = nodes
                .borrow()
                .iter()
                .find(|(_, state)| state.name == node_name)
                .map(|(id, _)| *id);
            let Some(global_id) = global_id else {
                log::warn!("[audio-native] set-volume: unknown node {node_name}");
                return;
            };
            let proxies_guard = proxies.borrow();
            let Some(node) = proxies_guard.get(&global_id) else {
                log::warn!("[audio-native] set-volume: unbound node {node_name}");
                return;
            };
            let data = build_props_pod(None, Some(linear), channel_count);
            if let Some(pod) = Pod::from_bytes(&data) {
                node.set_param(ParamType::Props, 0, pod);
            } else {
                log::error!("[audio-native] set-volume: built pod invalid");
            }
        }
        NativeCommand::SetMute { node_name, muted } => {
            let global_id = nodes
                .borrow()
                .iter()
                .find(|(_, state)| state.name == node_name)
                .map(|(id, _)| *id);
            let Some(global_id) = global_id else {
                log::warn!("[audio-native] set-mute: unknown node {node_name}");
                return;
            };
            let proxies_guard = proxies.borrow();
            let Some(node) = proxies_guard.get(&global_id) else {
                log::warn!("[audio-native] set-mute: unbound node {node_name}");
                return;
            };
            let data = build_props_pod(Some(muted), None, 0);
            if let Some(pod) = Pod::from_bytes(&data) {
                node.set_param(ParamType::Props, 0, pod);
            } else {
                log::error!("[audio-native] set-mute: built pod invalid");
            }
        }
        NativeCommand::SetDefault { node_name, is_output } => {
            let value = serde_json::json!({ "name": node_name }).to_string();
            let key = if is_output {
                "default.audio.sink"
            } else {
                "default.audio.source"
            };
            let guard = default_metadata.borrow();
            match guard.as_ref() {
                Some(metadata) => {
                    metadata.set_property(0, key, Some("Spa:String:JSON"), Some(&value));
                }
                None => log::warn!("[audio-native] set-default: default metadata not bound"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_media_class_filters_non_audio_nodes() {
        assert_eq!(classify_media_class(Some("Audio/Sink")), Some(true));
        assert_eq!(classify_media_class(Some("Audio/Source")), Some(false));
        assert_eq!(classify_media_class(Some("Audio/Sink/Internal")), None);
        assert_eq!(classify_media_class(Some("Video/Sink")), None);
        assert_eq!(classify_media_class(None), None);
    }

    #[test]
    fn default_value_name_parses_json_and_bare_strings() {
        assert_eq!(
            default_value_name(r#"{"name": "alsa_output.pci"}"#),
            Some("alsa_output.pci".to_string())
        );
        assert_eq!(
            default_value_name(r#""alsa_output.pci""#),
            Some("alsa_output.pci".to_string())
        );
        assert_eq!(default_value_name("null"), None);
        assert_eq!(default_value_name("not json"), None);
    }

    #[test]
    fn volume_conversion_is_cubic_and_round_trips() {
        // wpctl-style percentages are the cubic root of the linear volume.
        assert!((ui_volume_from_linear(1.0) - 1.0).abs() < 1e-6);
        assert!(ui_volume_from_linear(0.0).abs() < 1e-6);
        let linear = 0.5f32;
        let ui = ui_volume_from_linear(linear);
        assert!(ui > 0.79 && ui < 0.80, "cbrt(0.5) ~= 0.7937, got {ui}");
        assert!((f64::from(linear_from_ui(ui)) - f64::from(linear)).abs() < 1e-5);
        assert_eq!(linear_from_ui(-1.0), 0.0);
        assert_eq!(linear_from_ui(2.0), 1.0);
    }

    /// Live check against the session's PipeWire socket. Ignored by
    /// default (CI runners have no PipeWire); run manually with
    /// `cargo test -p waft-plugin-audio live_pipe_wire_snapshot -- --ignored --nocapture`.
    #[test]
    #[ignore = "requires a running PipeWire session"]
    fn live_pipe_wire_snapshot() {
        let backend = NativeBackend::start().expect("native backend start");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !backend.is_ready() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(backend.is_ready(), "backend became ready");
        assert!(!backend.is_failed(), "backend did not fail");
        let snapshot = backend.snapshot();
        println!(
            "sinks: {:?}\ndefault sink: {:?}\nsources: {:?}\ndefault source: {:?}",
            snapshot
                .sinks
                .iter()
                .map(|d| (d.id.clone(), d.name.clone(), d.volume, d.muted))
                .collect::<Vec<_>>(),
            snapshot.default_sink,
            snapshot
                .sources
                .iter()
                .map(|d| (d.id.clone(), d.name.clone(), d.volume, d.muted))
                .collect::<Vec<_>>(),
            snapshot.default_source,
        );
        assert!(
            !snapshot.sinks.is_empty() || !snapshot.sources.is_empty(),
            "live PipeWire session has audio devices"
        );

        // Change-event verification: bump the leftover `waft_test` sink's
        // volume (a null sink, safe to mutate), expect a change event and a
        // refreshed snapshot, then restore the original volume. The guard
        // restores even when an assertion fails.
        let Some(test_sink) = snapshot.sinks.iter().find(|d| d.id == "waft_test") else {
            eprintln!("skipping change-event check: no waft_test sink on this session");
            drop(backend);
            return;
        };
        let original = test_sink.volume;
        struct RestoreVolume<'a>(&'a str, f64);
        impl Drop for RestoreVolume<'_> {
            fn drop(&mut self) {
                let percent = (self.1 * 100.0).round().clamp(0.0, 150.0) as u32;
                let _ = std::process::Command::new("pactl")
                    .args(["set-sink-volume", self.0, &format!("{percent}%")])
                    .spawn()
                    .expect("pactl restore spawn")
                    .wait();
            }
        }
        let _restore = RestoreVolume("waft_test", original);

        let mut rx = backend
            .subscribe_changes()
            .expect("subscribe to change events");

        let mut change = std::process::Command::new("pactl")
            .args(["set-sink-volume", "waft_test", "30%"])
            .spawn()
            .expect("pactl set-sink-volume spawn");
        let _ = change.wait();

        let expected = 0.3_f64;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut received = false;
        let mut matched = false;
        while std::time::Instant::now() < deadline {
            match rx.blocking_recv() {
                Some(()) => {
                    received = true;
                    let volume = backend
                        .snapshot()
                        .sinks
                        .iter()
                        .find(|d| d.id == "waft_test")
                        .map(|d| d.volume);
                    if volume.is_some_and(|volume| (volume - expected).abs() < 0.005) {
                        matched = true;
                        break;
                    }
                    // Keep waiting: coalesced events may lag the mirror by a
                    // few param pushes.
                }
                None => break,
            }
        }
        assert!(received, "change event delivered after volume change");
        let final_ids: Vec<_> = backend.snapshot().sinks.iter().map(|d| d.id.clone()).collect();
        eprintln!("[diag] final sink ids: {final_ids:?}");
        assert!(
            matched,
            "snapshot reflected the new volume; got {:?}",
            backend.snapshot().sinks.iter().find(|d| d.id == "waft_test").map(|d| d.volume)
        );
        drop(backend);
    }

    #[test]
    fn build_props_pod_round_trips_through_parser() {
        // mute + 2-channel volume
        let data = build_props_pod(Some(true), Some(0.027), 2);
        let pod = Pod::from_bytes(&data).expect("built pod");
        assert_eq!(pod.type_(), SpaTypes::Object);
        let parsed = parse_props_pod(pod);
        assert_eq!(parsed.muted, Some(true));
        let linear = parsed
            .linear_volume
            .expect("volume present after round-trip");
        assert!((linear - 0.027).abs() < 1e-6);
        assert_eq!(parsed.channel_count, Some(2));

        // mute-only pod leaves volume untouched
        let data = build_props_pod(Some(false), None, 0);
        let pod = Pod::from_bytes(&data).expect("built pod");
        let parsed = parse_props_pod(pod);
        assert_eq!(parsed.muted, Some(false));
        assert_eq!(parsed.linear_volume, None);
        assert_eq!(parsed.channel_count, None);
    }

    #[test]
    fn pod_readers_decode_hand_built_bytes() {
        use pw::spa::pod::Pod;

        // Float pod: header (size u32, type u32) + f32 body.
        let mut float = Vec::new();
        float.extend_from_slice(&4u32.to_ne_bytes());
        float.extend_from_slice(&(SpaTypes::Float.0).to_ne_bytes());
        float.extend_from_slice(&0.25f32.to_ne_bytes());
        float.extend_from_slice(&[0u8; 4]); // pods are 8-byte padded
        let pod_float = Pod::from_bytes(&float).expect("pod");
        assert_eq!(pod_f32(pod_float), Some(0.25));
        assert_eq!(pod_bool(pod_float), None);
        assert_eq!(pod_f32_array(pod_float), None);

        // Bool pod: header + u8 body.
        let mut boolean = Vec::new();
        boolean.extend_from_slice(&1u32.to_ne_bytes());
        boolean.extend_from_slice(&(SpaTypes::Bool.0).to_ne_bytes());
        boolean.push(1);
        boolean.extend_from_slice(&[0u8; 7]); // pods are 8-byte padded
        let pod_boolean = Pod::from_bytes(&boolean).expect("pod");
        assert_eq!(pod_bool(pod_boolean), Some(true));

        // Array pod: header + array body header (child size, child type) + floats.
        let mut array = Vec::new();
        array.extend_from_slice(&16u32.to_ne_bytes());
        array.extend_from_slice(&(SpaTypes::Array.0).to_ne_bytes());
        array.extend_from_slice(&4u32.to_ne_bytes());
        array.extend_from_slice(&(SpaTypes::Float.0).to_ne_bytes());
        array.extend_from_slice(&0.5f32.to_ne_bytes());
        array.extend_from_slice(&0.25f32.to_ne_bytes());
        let pod_array = Pod::from_bytes(&array).expect("pod");
        assert_eq!(pod_f32_array(pod_array), Some(vec![0.5, 0.25]));
    }
}
