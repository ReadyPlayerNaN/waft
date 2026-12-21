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
    pub cards: std::collections::BTreeMap<String, waft_plugin::entity::audio::AudioCard>,
    pub sinks: Vec<AudioDevice>,
    pub sources: Vec<AudioDevice>,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    pub graph: waft_plugin::entity::audio::AudioGraph,
    /// Registry-confirmed drops of preset-owned proxies; consumed with the graph.
    pub(crate) retired_links: std::collections::BTreeSet<(u64, u64)>,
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
    if cubic.is_finite() { cubic } else { 0.0 }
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

/// Read a fixed-size `Int`/`Id` pod body. Both share the 8-byte header +
/// i32 layout.
fn pod_i32(pod: &Pod) -> Option<i32> {
    let type_ = pod.type_();
    if type_ != SpaTypes::Int && type_ != SpaTypes::Id {
        return None;
    }
    let bytes = pod.as_bytes();
    if bytes.len() < 12 {
        return None;
    }
    let raw: [u8; 4] = bytes[8..12].try_into().ok()?;
    Some(i32::from_ne_bytes(raw))
}

/// Read a `String` pod body (header + bytes + NUL).
fn pod_string(pod: &Pod) -> Option<String> {
    if pod.type_() != SpaTypes::String {
        return None;
    }
    let bytes = pod.as_bytes();
    if bytes.len() < 8 {
        return None;
    }
    let size = bytes.len() - 8;
    let raw = &bytes[8..8 + size];
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    String::from_utf8(raw[..end].to_vec()).ok()
}

/// Read an `Array` pod of ints/ids (child size 4).
fn pod_i32_array(pod: &Pod) -> Option<Vec<i32>> {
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
                let raw: [u8; 4] = bytes[16 + i * 4..20 + i * 4]
                    .try_into()
                    .expect("slice index");
                i32::from_ne_bytes(raw)
            })
            .collect(),
    )
}

/// Walk a `Struct` pod and collect its top-level `(String, String)` pairs.
/// The route `info` field is `Struct(Int count, (String key, String value)*)`;
/// non-string children are skipped.
fn pod_struct_string_pairs(pod: &Pod) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    if pod.type_() != SpaTypes::Struct {
        return pairs;
    }
    let bytes = pod.as_bytes();
    let mut off = 8usize;
    let mut pending_key: Option<String> = None;
    while off + 8 <= bytes.len() {
        let size =
            u32::from_ne_bytes(bytes[off..off + 4].try_into().expect("slice index")) as usize;
        let type_ = u32::from_ne_bytes(bytes[off + 4..off + 8].try_into().expect("slice index"));
        if size == 0 {
            break;
        }
        let padding = (8 - (size % 8)) % 8;
        let end = (off + 8 + size + padding).min(bytes.len());
        if off + 8 + size > end {
            break;
        }
        if let Some(child) = Pod::from_bytes(&bytes[off..end])
            && child.type_().as_raw() == type_
            && type_ == pw::spa::sys::SPA_TYPE_String
            && let Some(text) = pod_string(child)
        {
            match pending_key.take() {
                Some(key) => pairs.push((key, text)),
                None => pending_key = Some(text),
            }
        }
        // Pods are 8-byte aligned.
        off += 8 + size + padding;
    }
    pairs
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
                let raw: [u8; 4] = bytes[16 + i * 4..20 + i * 4]
                    .try_into()
                    .expect("slice index");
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

/// Snapshot of one card route (a port), parsed from the device's
/// `Route` (active) or `EnumRoute` (available) param pod.
#[derive(Debug, Clone, Default, PartialEq)]
struct RouteSnapshot {
    muted: Option<bool>,
    device: Option<i32>,
    index: i32,
    direction_input: bool,
    name: String,
    description: String,
    /// `Some(true)`/`Some(false)` when the server reported explicit
    /// availability (`yes`/`no`); `None` when unknown.
    available: Option<bool>,
    /// Card-internal device indexes this route belongs to.
    devices: Vec<i32>,
    /// Pulse-style port type ("HDMI", "Line", ...) derived from the route
    /// name + `port.type` info entry; feeds the shared label/type helpers.
    port_type: Option<String>,
    /// EDID product name for display ports ("LS49AG95"); labels HDMI sinks
    /// with the monitor model, matching the pactl path.
    product_name: Option<String>,
}

/// Parse a `Route`/`EnumRoute` param pod (`SPA_TYPE_OBJECT_ParamRoute`).
fn parse_route_pod(pod: &Pod) -> Option<RouteSnapshot> {
    let obj = pod.as_object().ok()?;
    if obj.type_() != SpaTypes::ObjectParamRoute {
        return None;
    }
    let mut route = RouteSnapshot::default();
    let mut info_pairs: Vec<(String, String)> = Vec::new();
    for prop in obj.props() {
        let key = prop.key().0;
        let value = prop.value();
        match key {
            k if k == pw::spa::sys::SPA_PARAM_ROUTE_index => route.index = pod_i32(value)?,
            k if k == pw::spa::sys::SPA_PARAM_ROUTE_direction => {
                route.direction_input = pod_i32(value)? == 0; // spa_direction: Input = 0
            }
            k if k == pw::spa::sys::SPA_PARAM_ROUTE_name => route.name = pod_string(value)?,
            k if k == pw::spa::sys::SPA_PARAM_ROUTE_description => {
                route.description = pod_string(value).unwrap_or_default();
            }
            k if k == pw::spa::sys::SPA_PARAM_ROUTE_available => {
                route.available = match pod_i32(value) {
                    Some(1) => Some(false), // SPA_PARAM_AVAILABILITY_no
                    Some(2) => Some(true),  // SPA_PARAM_AVAILABILITY_yes
                    _ => None,
                };
            }
            k if k == pw::spa::sys::SPA_PARAM_ROUTE_device => route.device = pod_i32(value),
            k if k == pw::spa::sys::SPA_PARAM_ROUTE_props => {
                route.muted = parse_props_pod(value).muted;
            }
            k if k == pw::spa::sys::SPA_PARAM_ROUTE_devices => {
                route.devices = pod_i32_array(value).unwrap_or_default();
            }
            k if k == pw::spa::sys::SPA_PARAM_ROUTE_info => {
                info_pairs.extend(pod_struct_string_pairs(value));
            }
            _ => {}
        }
    }
    if route.name.is_empty() {
        return None;
    }
    let port_type = info_pairs
        .iter()
        .find(|(k, _)| k == "port.type")
        .map(|(_, v)| v.as_str());
    route.port_type = pulse_port_type(&route.name, port_type);
    route.product_name = info_pairs
        .iter()
        .find(|(k, _)| k == "device.product.name")
        .map(|(_, v)| v.clone());
    Some(route)
}

/// Parse a `Profile`/`EnumProfile` param pod: index and name.
fn parse_profile_pod(pod: &Pod) -> Option<(i32, String)> {
    let obj = pod.as_object().ok()?;
    if obj.type_() != SpaTypes::ObjectParamProfile {
        return None;
    }
    let mut index = None;
    let mut name = None;
    for prop in obj.props() {
        let key = prop.key().0;
        let value = prop.value();
        match key {
            k if k == pw::spa::sys::SPA_PARAM_PROFILE_index => index = pod_i32(value),
            k if k == pw::spa::sys::SPA_PARAM_PROFILE_name => name = pod_string(value),
            _ => {}
        }
    }
    Some((index?, name.unwrap_or_default()))
}

/// Map a PipeWire route to the pulse-style port type the shared label/type
/// helpers expect (`pactl` prints e.g. "(type: HDMI)"). The `port.type`
/// info entry is coarse ("hdmi", "analog", ...); pulse refines analog
/// ports by route name, so mirror that.
pub fn pulse_port_type(route_name: &str, port_type: Option<&str>) -> Option<String> {
    match port_type {
        Some("hdmi") => Some("HDMI".to_string()),
        Some("displayport") => Some("DisplayPort".to_string()),
        Some("spdif") => Some("SPDIF".to_string()),
        Some("analog") => {
            let name = route_name;
            if name.contains("headphones") {
                Some("Headphones".to_string())
            } else if name.contains("headset") {
                Some("Headset".to_string())
            } else if name.contains("speaker") {
                Some("Speaker".to_string())
            } else if name.contains("mic") {
                Some("Mic".to_string())
            } else {
                Some("Line".to_string())
            }
        }
        _ => None,
    }
}

/// Serialize a device `Route` param object selecting a route: index,
/// the card device it applies to, the device list, and save.
/// Raw SPA pod bytes (object subtype `SPA_TYPE_OBJECT_ParamRoute`,
/// param id `SPA_PARAM_Route`).
fn build_route_pod(index: i32, devices: &[i32]) -> Vec<u8> {
    build_route_with_props(index, devices, None)
}
fn build_route_with_props(index: i32, devices: &[i32], props: Option<&Pod>) -> Vec<u8> {
    use std::mem::MaybeUninit;

    let mut data = Vec::with_capacity(128);
    let mut builder = pw::spa::pod::builder::Builder::new(&mut data);
    let mut frame = MaybeUninit::uninit();
    // SAFETY: the frame is popped before `data` is read.
    unsafe {
        builder
            .push_object(
                &mut frame,
                pw::spa::sys::SPA_TYPE_OBJECT_ParamRoute,
                pw::spa::sys::SPA_PARAM_Route,
            )
            .expect("push object frame");
    }
    builder
        .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_index, 0)
        .expect("add route index prop");
    builder.add_int(index).expect("add route index");
    builder
        .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_device, 0)
        .expect("add route device prop");
    builder
        .add_int(devices.first().copied().unwrap_or_default())
        .expect("add route device");
    builder
        .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_devices, 0)
        .expect("add route devices prop");
    let devices_vec = devices.to_vec();
    // SAFETY: `devices_vec` is a contiguous i32 slice matching the declared
    // child size/type.
    unsafe {
        builder
            .add_array(
                4,
                pw::spa::sys::SPA_TYPE_Int,
                devices_vec.len() as u32,
                devices_vec.as_ptr().cast(),
            )
            .expect("add route devices array");
    }
    if let Some(props) = props {
        builder
            .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_props, 0)
            .expect("add route props");
        builder
            .raw_padded(props.as_bytes())
            .expect("write nested props pod");
    }
    builder
        .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_save, 0)
        .expect("add route save prop");
    builder.add_bool(true).expect("add route save");
    // SAFETY: pushed above, initialized by push_object, and not moved since.
    unsafe {
        builder.pop(frame.assume_init_mut());
    }
    data
}

/// Serialize a device `Profile` param object selecting a profile by index.
fn build_profile_pod(index: i32) -> Vec<u8> {
    use std::mem::MaybeUninit;

    let mut data = Vec::with_capacity(64);
    let mut builder = pw::spa::pod::builder::Builder::new(&mut data);
    let mut frame = MaybeUninit::uninit();
    // SAFETY: the frame is popped before `data` is read.
    unsafe {
        builder
            .push_object(
                &mut frame,
                pw::spa::sys::SPA_TYPE_OBJECT_ParamProfile,
                pw::spa::sys::SPA_PARAM_Profile,
            )
            .expect("push object frame");
    }
    builder
        .add_prop(pw::spa::sys::SPA_PARAM_PROFILE_index, 0)
        .expect("add profile index prop");
    builder.add_int(index).expect("add profile index");
    builder
        .add_prop(pw::spa::sys::SPA_PARAM_PROFILE_save, 0)
        .expect("add profile save prop");
    builder.add_bool(true).expect("add profile save");
    // SAFETY: pushed above, initialized by push_object, and not moved since.
    unsafe {
        builder.pop(frame.assume_init_mut());
    }
    data
}

/// A command for the native backend's mainloop thread.
type EffectiveDefaults = (Option<String>, Option<String>);
#[derive(Debug)]
pub enum NativeCommand {
    Cable {
        output: u64,
        input: u64,
        connect: bool,
    },
    PresetLinks {
        desired: std::collections::BTreeSet<(u64, u64)>,
        additions: Vec<(u64, u64)>,
    },
    /// Set a sink/source volume; `ui_volume` is on the cubic user scale
    /// (identical to wpctl percentages).
    SetVolume { node_name: String, ui_volume: f64 },
    /// Mute or unmute a sink/source.
    SetMute { node_name: String, muted: bool },
    /// Make a node the session default (WirePlumber default metadata).
    SetDefault {
        node_name: String,
        is_output: bool,
        reply: tokio::sync::oneshot::Sender<
            anyhow::Result<tokio::sync::watch::Receiver<EffectiveDefaults>>,
        >,
    },
    /// Activate a card profile by name (WirePlumber profile names match
    /// pactl's, e.g. "output:hdmi-stereo").
    SetProfile {
        card_name: String,
        profile_name: String,
    },
    /// Activate a route (port) on the card the node belongs to.
    SetPort {
        node_name: String,
        port: String,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    /// Create a virtual output device (null sink via the adapter factory).
    /// The node appears in the registry and flows through the mirror like
    /// any other sink.
    CreateNullSink {
        node_name: String,
        description: String,
    },
    /// Destroy a node by mirror name (virtual device removal). Accepts the
    /// sink name only; monitor sources die with their sink.
    DestroyNode { node_name: String },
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
            .push_object(
                &mut frame,
                pw::spa::sys::SPA_TYPE_OBJECT_Props,
                pw::spa::sys::SPA_PARAM_Props,
            )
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
    /// Raw identity fields for route-aware recomputation in
    /// `refresh_derived` (label/type/connection depend on the active route).
    description: String,
    nick: Option<String>,
    icon_name: Option<String>,
    bus: Option<String>,
    form_factor: Option<String>,
    /// Global id of the owning card device (`device.id` node prop).
    card_global_id: Option<u32>,
    /// Card-internal device index (`card.profile.device` node prop).
    profile_device: Option<i32>,
    /// Active route (port) name, derived from the card's Route params.
    active_port: Option<String>,
}

/// Mirror of one card device (its routes and profiles). Keyed by global id.
#[derive(Debug, Default, Clone)]
struct DeviceState {
    /// `device.name` global prop ("alsa_card.pci-..."); matches the pactl
    /// card ids, so the port product-name lookup keeps the same keys.
    name: String,
    /// `device.bus` global prop ("pci", "usb", "bluetooth", ...). Raw
    /// registry nodes do not all carry `device.bus` themselves (bluetooth
    /// nodes don't; the pulse view synthesizes it), so nodes inherit it
    /// from their card in `refresh_derived_single`.
    bus: Option<String>,
    /// Available routes (`EnumRoute` params) by route name.
    routes: HashMap<String, RouteSnapshot>,
    /// Active routes (`Route` params) by direction ("Input"/"Output").
    active_routes: HashMap<(bool, Option<i32>), RouteSnapshot>,
    /// Available profiles (`EnumProfile`) by name -> index.
    profiles: HashMap<String, i32>,
    /// Active profile index (`Profile` param).
    active_profile: Option<i32>,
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
                if let Err(e) = run_mainloop(
                    &shared_t,
                    &ready_t,
                    &failed_main,
                    &change_t,
                    cmd_rx,
                    quit_rx,
                ) {
                    log::error!("[audio-native] mainloop thread failed: {e:#}");
                    // The thread failed outside the connect error path;
                    // mark it so the selector falls back.
                    if let Ok(mut failed) = failed_err.lock() {
                        *failed = true;
                    }
                    emit_change(&change_t);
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
    pub fn subscribe_changes(&self) -> anyhow::Result<tokio::sync::mpsc::Receiver<()>> {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let mut slot = self
            .change_tx
            .lock()
            .map_err(|poisoned| anyhow!("change sender state poisoned: {poisoned}"))?;
        if slot.is_some() {
            log::warn!("[audio-native] replacing an existing change subscription");
        }
        // Replay the current mirror, including readiness/failure published before subscription.
        tx.try_send(())
            .context("initial native snapshot notification")?;
        *slot = Some(tx);
        Ok(rx)
    }

    pub(crate) fn routing_snapshot(&self) -> NativeSnapshot {
        let mut state = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = state.clone();
        state.retired_links.clear();
        snapshot
    }

    /// Read the mirrored snapshot. Empty until [`Self::is_ready`].
    pub fn snapshot(&self) -> NativeSnapshot {
        self.shared
            .lock()
            .map(|snapshot| snapshot.clone())
            .unwrap_or_else(|poisoned| {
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
fn card_entities(
    nodes: &HashMap<u32, NodeState>,
    devices: &HashMap<u32, DeviceState>,
    defaults: &Defaults,
) -> std::collections::BTreeMap<String, waft_plugin::entity::audio::AudioCard> {
    use waft_plugin::entity::audio::{
        AudioCard, AudioCardProfile, AudioCardSink, AudioCardSource, AudioPort,
    };
    devices
        .iter()
        .filter(|(_, d)| !d.name.is_empty())
        .map(|(id, d)| {
            let mut profiles: Vec<_> = d
                .profiles
                .keys()
                .map(|name| AudioCardProfile {
                    name: name.clone(),
                    description: name.clone(),
                    available: true,
                })
                .collect();
            profiles.sort_by(|a, b| a.name.cmp(&b.name));
            let mut card = AudioCard {
                name: d.name.clone(),
                device_type: "card".into(),
                connection_type: d.bus.clone(),
                active_profile: d
                    .profiles
                    .iter()
                    .find(|(_, idx)| Some(**idx) == d.active_profile)
                    .map(|(n, _)| n.clone())
                    .unwrap_or_default(),
                profiles,
                sinks: vec![],
                sources: vec![],
            };
            let mut endpoints: Vec<_> = nodes
                .values()
                .filter(|n| n.card_global_id == Some(*id))
                .collect();
            endpoints.sort_by(|a, b| a.name.cmp(&b.name));
            for n in endpoints {
                let dev = &n.device;
                let mut ports: Vec<_> = d
                    .routes
                    .values()
                    .filter(|r| {
                        r.direction_input != n.is_output
                            && (r.devices.is_empty()
                                || n.profile_device.is_some_and(|i| r.devices.contains(&i)))
                            && n.profile_device.is_some()
                    })
                    .map(|r| AudioPort {
                        name: r.name.clone(),
                        description: r.description.clone(),
                        available: r.available != Some(false),
                    })
                    .collect();
                ports.sort_by(|a, b| a.name.cmp(&b.name));
                if n.is_output {
                    card.sinks.push(AudioCardSink {
                        sink_name: n.name.clone(),
                        name: dev.name.clone(),
                        device_type: dev.device_type.clone(),
                        connection_type: dev.connection_type.clone(),
                        volume: dev.volume,
                        muted: dev.muted,
                        default: defaults.sink.as_ref() == Some(&n.name),
                        active_port: n.active_port.clone(),
                        ports,
                    });
                } else {
                    card.sources.push(AudioCardSource {
                        source_name: n.name.clone(),
                        name: dev.name.clone(),
                        device_type: dev.device_type.clone(),
                        connection_type: dev.connection_type.clone(),
                        volume: dev.volume,
                        muted: dev.muted,
                        default: defaults.source.as_ref() == Some(&n.name),
                        active_port: n.active_port.clone(),
                        ports,
                    });
                }
            }
            (d.name.clone(), card)
        })
        .collect()
}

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
/// Stores the raw identity fields; route-aware fields (label, port types)
/// are recomputed by `refresh_derived`.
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
    let description = props
        .get("node.description")
        .map(str::to_string)
        .unwrap_or_else(|| name.clone());
    state.nick = props.get("node.nick").map(str::to_string);
    state.icon_name = props.get("device.icon_name").map(str::to_string);
    state.bus = props.get("device.bus").map(str::to_string);
    state.form_factor = props.get("device.form_factor").map(str::to_string);
    state.card_global_id = props
        .get("device.id")
        .and_then(|value| value.parse::<u32>().ok());
    state.profile_device = props
        .get("card.profile.device")
        .and_then(|value| value.parse::<i32>().ok());

    state.name = name;
    state.is_output = is_output;
    state.description = description;
    refresh_derived_single(state, &HashMap::new());
}

/// Recompute route-derived fields for one node. Called with the full device
/// map by `refresh_derived`; with an empty map it produces the route-less
/// baseline (same values the wpctl path shows).
fn refresh_derived_single(state: &mut NodeState, devices: &HashMap<u32, DeviceState>) {
    let card = state.card_global_id.and_then(|id| devices.get(&id));
    let route = card.and_then(|card| {
        card.active_routes
            .get(&(!state.is_output, state.profile_device))
    });
    let card_name = card.map(|card| card.name.clone());
    if let Some(muted) = route.and_then(|r| r.muted) {
        state.device.muted = muted;
    }
    state.active_port = route.map(|route| route.name.clone());
    let port_type = route.as_ref().and_then(|route| route.port_type.as_deref());
    let bus = state
        .bus
        .clone()
        .or_else(|| card.and_then(|card| card.bus.clone()));

    let mut card_ports: pactl::CardPortMap = HashMap::new();
    if let (Some(card_name), Some(route)) = (card_name.as_deref(), route)
        && let Some(product) = route.product_name.as_deref().filter(|p| !p.is_empty())
    {
        card_ports.insert(
            (card_name.to_string(), route.name.clone()),
            pactl::CardPortInfo {
                product_name: Some(product.to_string()),
            },
        );
    }

    state.device.device_type = pactl::compute_device_type(
        state.form_factor.as_deref(),
        state.icon_name.as_deref(),
        port_type,
        !state.is_output,
    );
    state.device.connection_type = pactl::compute_connection_type(bus.as_deref(), port_type);
    state.device.name = pactl::compute_label(
        &state.description,
        &state.nick,
        &card_name,
        &state.active_port,
        &state.icon_name,
        &bus,
        &card_ports,
    );
}

/// Recompute route-derived fields for every node. Cheap (a handful of
/// audio nodes); called before every publish so any route/node change
/// keeps the derived fields consistent.
fn refresh_derived(nodes: &mut HashMap<u32, NodeState>, devices: &HashMap<u32, DeviceState>) {
    for state in nodes.values_mut() {
        refresh_derived_single(state, devices);
    }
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
    // Proxies for nodes created via commands (null sinks). Server-side the
    // adapter factory owns the node; keeping the proxies alive until loop
    // exit is belt and braces against client-side lifetime surprises.
    let created_nodes: Rc<RefCell<Vec<Node>>> = Rc::new(RefCell::new(Vec::new()));

    let nodes: Rc<RefCell<HashMap<u32, NodeState>>> = Rc::new(RefCell::new(HashMap::new()));
    let (effective_tx, _) = tokio::sync::watch::channel::<EffectiveDefaults>((None, None));
    let cmd_effective = effective_tx.clone();
    let defaults: Rc<RefCell<Defaults>> = Rc::new(RefCell::new(Defaults::default()));

    // Bound proxies and listeners, kept alive for the mainloop lifetime.
    // The global callbacks are `Fn`, so mutable registry-side state lives
    // in thread-local RefCells (single-threaded mainloop; pw-mon pattern).
    let proxies: Rc<RefCell<HashMap<u32, Node>>> = Rc::new(RefCell::new(HashMap::new()));
    let metadata_proxies: Rc<RefCell<Vec<Metadata>>> = Rc::new(RefCell::new(Vec::new()));
    let node_listeners: Rc<RefCell<Vec<NodeListener>>> = Rc::new(RefCell::new(Vec::new()));
    let metadata_listeners: Rc<RefCell<Vec<MetadataListener>>> = Rc::new(RefCell::new(Vec::new()));
    let device_listeners: Rc<RefCell<Vec<pw::device::DeviceListener>>> =
        Rc::new(RefCell::new(Vec::new()));
    let devices: Rc<RefCell<HashMap<u32, DeviceState>>> = Rc::new(RefCell::new(HashMap::new()));
    let device_proxies: Rc<RefCell<HashMap<u32, pw::device::Device>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let metadata_seen: Rc<Cell<Option<u32>>> = Rc::new(Cell::new(None));

    // Consistency helper: recompute route-derived fields from the current
    // mirrors, then publish. Every listener funnels through this so node and
    // route updates can arrive in any order.
    let sync_and_publish = {
        let defaults = Rc::clone(&defaults);
        move |nodes: &RefCell<HashMap<u32, NodeState>>,
              devices: &RefCell<HashMap<u32, DeviceState>>,
              shared: &Mutex<NativeSnapshot>,
              change_tx: &Mutex<Option<tokio::sync::mpsc::Sender<()>>>| {
            {
                let mut nodes_guard = nodes.borrow_mut();
                refresh_derived(&mut nodes_guard, &devices.borrow());
            }
            if let Ok(mut snapshot) = shared.lock() {
                snapshot.cards =
                    card_entities(&nodes.borrow(), &devices.borrow(), &defaults.borrow());
            }
            publish(shared, &nodes.borrow(), &defaults.borrow(), change_tx);
        }
    };
    // Bound default-metadata proxy for the command handler (set-default).
    let default_metadata: Rc<RefCell<Option<Metadata>>> = Rc::new(RefCell::new(None));

    let graph = Rc::new(RefCell::new(crate::patchbay::RegistryGraph::default()));
    let publish_graph = {
        let graph = graph.clone();
        let shared = shared.clone();
        let change_tx = change_tx.clone();
        move |retired: Option<(u64, u64)>| {
            let mut state = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            state.graph = graph.borrow().snapshot();
            state.retired_links.extend(retired);
            drop(state);
            emit_change(&change_tx);
        }
    };
    // Correlate registry removal with the actual owned link global, not just
    // its ports: an external cable on the same pair must never count as ours.
    let bound_links = Rc::new(RefCell::new(
        HashMap::<u32, ((u64, u64), Rc<Cell<bool>>)>::new(),
    ));
    let graph_listener = registry
        .add_listener_local()
        .global({
            let graph = graph.clone();
            let publish = publish_graph.clone();
            move |g| {
                if matches!(
                    g.type_,
                    ObjectType::Node | ObjectType::Device | ObjectType::Port | ObjectType::Link
                ) && let Some(p) = g.props.as_ref()
                {
                    graph.borrow_mut().insert(g.id, g.type_.clone(), p);
                    publish(None);
                }
            }
        })
        .global_remove({
            let bound_links = bound_links.clone();
            let graph = graph.clone();
            let publish = publish_graph.clone();
            move |id| {
                let retired = bound_links
                    .borrow_mut()
                    .remove(&id)
                    .and_then(|(pair, policy)| policy.get().then_some(pair));
                if graph.borrow_mut().remove(id) || retired.is_some() {
                    publish(retired);
                }
            }
        })
        .register();
    let nodes_registry_listener = {
        let registry_bind = registry.clone();
        let proxies = Rc::clone(&proxies);
        let node_listeners = Rc::clone(&node_listeners);
        let devices_global = Rc::clone(&devices);
        let sync_global = sync_and_publish.clone();
        let devices_remove = Rc::clone(&devices);
        let sync_remove = sync_and_publish.clone();
        registry
            .add_listener_local()
            .global({
                let devices = devices_global;
                let sync_and_publish = sync_global;
                let nodes = Rc::clone(&nodes);
                let shared = Arc::clone(&shared);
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
                    let change_info = Arc::clone(&change_tx);
                    let devices_info = Rc::clone(&devices);
                    let sync_info = sync_and_publish.clone();
                    let nodes_param = Rc::clone(&nodes);
                    let shared_param = Arc::clone(&shared);
                    let change_param = Arc::clone(&change_tx);
                    let devices_param = Rc::clone(&devices);
                    let sync_param = sync_and_publish.clone();
                    let listener = node
                        .add_listener_local()
                        .info(move |info| {
                            let Some(props) = info.props() else {
                                return;
                            };
                            let nodes = &nodes_info;
                            let shared = shared_info.as_ref();
                            let devices = devices_info.as_ref();
                            let sync_and_publish = &sync_info;
                            let change_tx = change_info.as_ref();
                            let mut guard = nodes.borrow_mut();
                            // Some info updates omit props entirely or carry
                            // no media.class (partial updates after param
                            // changes); they must never evict a known audio
                            // node - nodes leave only via global_remove.
                            let Some(is_output) = classify_media_class(props.get("media.class"))
                            else {
                                return;
                            };
                            let state = guard.entry(global_id).or_insert_with(|| NodeState {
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
                                description: String::new(),
                                nick: None,
                                icon_name: None,
                                bus: None,
                                form_factor: None,
                                card_global_id: None,
                                profile_device: None,
                                active_port: None,
                            });
                            apply_identity(state, is_output, props, global_id);
                            let name = state.name.clone();
                            state.device.id = name;
                            drop(guard);
                            sync_and_publish(nodes, devices, shared, change_tx);
                        })
                        .param(move |_seq, id, _index, _next, param| {
                            if id != ParamType::Props {
                                return;
                            }
                            let Some(param) = param else { return };
                            let parsed = parse_props_pod(param);
                            let nodes = &nodes_param;
                            let shared = shared_param.as_ref();
                            let devices = devices_param.as_ref();
                            let sync_and_publish = &sync_param;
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
                            sync_and_publish(nodes, devices, shared, change_tx);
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
                let change_tx = Arc::clone(&change_tx);
                let devices = devices_remove;
                let sync_and_publish = sync_remove;
                move |id| {
                    if nodes.borrow_mut().remove(&id).is_some() {
                        sync_and_publish(&nodes, &devices, &shared, &change_tx);
                    }
                }
            })
            .register()
    };

    let metadata_registry_listener = {
        let registry_bind = registry.clone();
        let bound_id = Rc::clone(&metadata_seen);
        let removed_metadata = Rc::clone(&default_metadata);
        let removed_listeners = Rc::clone(&metadata_listeners);
        let removed_defaults = Rc::clone(&defaults);
        let removed_effective = effective_tx.clone();
        let removed_nodes = Rc::clone(&nodes);
        let removed_shared = Arc::clone(&shared);
        let removed_tx = Arc::clone(&change_tx);
        let metadata_seen = Rc::clone(&metadata_seen);
        let default_metadata = Rc::clone(&default_metadata);
        let metadata_listeners = Rc::clone(&metadata_listeners);
        let devices_global = Rc::clone(&devices);
        let sync_global = sync_and_publish.clone();
        registry
            .add_listener_local()
            .global({
                let shared = Arc::clone(&shared);
                let nodes = Rc::clone(&nodes);
                let change_tx = Arc::clone(&change_tx);
                move |global| {
                    if global.type_ != ObjectType::Metadata || metadata_seen.get().is_some() {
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
                    metadata_seen.set(Some(global.id));
                    let shared = Arc::clone(&shared);
                    let nodes = Rc::clone(&nodes);
                    let defaults = Rc::clone(&defaults);
                    let effective_tx = effective_tx.clone();
                    let change_tx = Arc::clone(&change_tx);
                    let devices = Rc::clone(&devices_global);
                    let sync_and_publish = sync_global.clone();
                    let listener = metadata
                        .add_listener_local()
                        .property(move |_subject, key, _type, value| {
                            let Some(key) = key else { return 0 };
                            match key {
                                "default.audio.sink" => {
                                    defaults.borrow_mut().sink = value.and_then(default_value_name);
                                }
                                "default.audio.source" => {
                                    defaults.borrow_mut().source =
                                        value.and_then(default_value_name);
                                }
                                _ => return 0,
                            }
                            {
                                let d = defaults.borrow();
                                effective_tx.send_replace((d.sink.clone(), d.source.clone()));
                            }
                            sync_and_publish(&nodes, &devices, &shared, &change_tx);
                            0
                        })
                        .register();
                    metadata_listeners.borrow_mut().push(listener);
                    *default_metadata.borrow_mut() = Some(metadata);
                }
            })
            .global_remove(move |id| {
                if bound_id.get() == Some(id) {
                    bound_id.set(None);
                    removed_listeners.borrow_mut().clear();
                    removed_metadata.borrow_mut().take();
                    *removed_defaults.borrow_mut() = Defaults::default();
                    removed_effective.send_replace((None, None));
                    publish(
                        &removed_shared,
                        &removed_nodes.borrow(),
                        &removed_defaults.borrow(),
                        &removed_tx,
                    );
                }
            })
            .register()
    };

    // Card devices: routes (ports) and profiles. The Route params feed the
    // route-derived node fields (active port, HDMI detection, monitor
    // product names); profiles support the set-profile action.
    let devices_registry_listener = {
        let registry_bind = registry.clone();
        let device_listeners_global = Rc::clone(&device_listeners);
        let devices_global = Rc::clone(&devices);
        let sync_global = sync_and_publish.clone();
        let nodes_global = Rc::clone(&nodes);
        let shared_global = Arc::clone(&shared);
        let change_global = Arc::clone(&change_tx);
        let device_proxies_global = Rc::clone(&device_proxies);
        let devices_remove = Rc::clone(&devices);
        let sync_remove = sync_and_publish.clone();
        let nodes_remove = Rc::clone(&nodes);
        let shared_remove = Arc::clone(&shared);
        let change_remove = Arc::clone(&change_tx);
        registry
            .add_listener_local()
            .global({
                let graph_for_devices = graph.clone();
                let update_graph = publish_graph.clone();
                let devices_bind = devices_global;
                let device_listeners_bind = device_listeners_global;
                let device_proxies_bind = device_proxies_global;
                let nodes = nodes_global;
                let shared = shared_global;
                let change_tx = change_global;
                let sync_and_publish = sync_global;
                move |global| {
                    if global.type_ != ObjectType::Device
                        || global
                            .props
                            .as_ref()
                            .and_then(|p| p.get("media.class"))
                            .is_some_and(|class| class != "Audio/Device")
                    {
                        return;
                    }
                    let name = global
                        .props
                        .as_ref()
                        .and_then(|props| props.get("device.name").map(str::to_string))
                        .unwrap_or_else(|| format!("device-{}", global.id));
                    let bus = global
                        .props
                        .as_ref()
                        .and_then(|props| props.get("device.bus").map(str::to_string));
                    let Ok(device) = registry_bind.bind::<pw::device::Device, _>(global) else {
                        log::warn!("[audio-native] failed to bind device {}", global.id);
                        return;
                    };
                    let global_id = global.id;
                    {
                        let mut guard = devices_bind.borrow_mut();
                        let card = guard.entry(global_id).or_default();
                        card.name = name.clone();
                        card.bus = bus.clone();
                    }
                    let device_graph = graph_for_devices.clone();
                    let update_graph = update_graph.clone();
                    let devices_info = Rc::clone(&devices_bind);
                    let nodes_info = Rc::clone(&nodes);
                    let shared_info = Arc::clone(&shared);
                    let change_info = Arc::clone(&change_tx);
                    let sync_info = sync_and_publish.clone();
                    let devices_param = Rc::clone(&devices_bind);
                    let nodes_param = Rc::clone(&nodes);
                    let shared_param = Arc::clone(&shared);
                    let change_param = Arc::clone(&change_tx);
                    let sync_param = sync_and_publish.clone();
                    let listener = device
                        .add_listener_local()
                        .info(move |info| {
                            // The registry global props can be sparse (e.g.
                            // bluetooth cards lack device.bus there while the
                            // device info carries it); refresh the card mirror
                            // from the authoritative info event.
                            let Some(props) = info.props() else {
                                return;
                            };
                            {
                                device_graph.borrow_mut().enrich_device(global_id, props);
                                update_graph(None);
                                let mut guard = devices_info.borrow_mut();
                                if let Some(card) = guard.get_mut(&global_id) {
                                    if let Some(name) = props.get("device.name") {
                                        card.name = name.to_string();
                                    }
                                    if let Some(bus) = props.get("device.bus") {
                                        card.bus = Some(bus.to_string());
                                    }
                                }
                            }
                            sync_info(&nodes_info, &devices_info, &shared_info, &change_info);
                        })
                        .param(move |_seq, id, _index, _next, param| {
                            let Some(param) = param else { return };
                            let devices = &devices_param;
                            let sync_and_publish = &sync_param;
                            match id {
                                ParamType::Route | ParamType::EnumRoute => {
                                    let Some(route) = parse_route_pod(param) else {
                                        return;
                                    };
                                    let mut guard = devices.borrow_mut();
                                    let card = guard.entry(global_id).or_default();
                                    card.name = name.clone();
                                    if id == ParamType::Route {
                                        if route.device.is_some() || route.devices.is_empty() {
                                            card.active_routes.insert(
                                                (route.direction_input, route.device),
                                                route,
                                            );
                                        } else {
                                            for index in &route.devices {
                                                card.active_routes.insert(
                                                    (route.direction_input, Some(*index)),
                                                    route.clone(),
                                                );
                                            }
                                        }
                                    } else {
                                        card.routes.insert(route.name.clone(), route);
                                    }
                                    drop(guard);
                                }
                                ParamType::Profile => {
                                    let Some((index, _name)) = parse_profile_pod(param) else {
                                        return;
                                    };
                                    let mut guard = devices.borrow_mut();
                                    let card = guard.entry(global_id).or_default();
                                    card.name = name.clone();
                                    card.active_profile = Some(index);
                                    drop(guard);
                                }
                                ParamType::EnumProfile => {
                                    let Some((index, profile_name)) = parse_profile_pod(param)
                                    else {
                                        return;
                                    };
                                    let mut guard = devices.borrow_mut();
                                    let card = guard.entry(global_id).or_default();
                                    card.name = name.clone();
                                    card.profiles.insert(profile_name, index);
                                    drop(guard);
                                }
                                _ => return,
                            }
                            sync_and_publish(&nodes_param, devices, &shared_param, &change_param);
                        })
                        .register();
                    device_listeners_bind.borrow_mut().push(listener);
                    device.subscribe_params(&[
                        ParamType::EnumRoute,
                        ParamType::Route,
                        ParamType::EnumProfile,
                        ParamType::Profile,
                    ]);
                    device.enum_params(1, Some(ParamType::EnumRoute), 0, u32::MAX);
                    device.enum_params(1, Some(ParamType::Route), 0, u32::MAX);
                    device.enum_params(1, Some(ParamType::EnumProfile), 0, u32::MAX);
                    device.enum_params(1, Some(ParamType::Profile), 0, u32::MAX);
                    device_proxies_bind.borrow_mut().insert(global.id, device);
                }
            })
            .global_remove({
                let devices = devices_remove;
                let nodes = nodes_remove;
                let shared = shared_remove;
                let change_tx = change_remove;
                let sync_and_publish = sync_remove;
                move |id| {
                    if devices.borrow_mut().remove(&id).is_some() {
                        sync_and_publish(&nodes, &devices, &shared, &change_tx);
                    }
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
        let loop_on_error = main_loop.downgrade();
        let error_tx = change_tx.clone();
        let ready_tx = change_tx.clone();
        let ready = Arc::clone(&ready);
        let failed = Arc::clone(&failed);
        let pending_seq = Rc::clone(&pending_seq);
        vec![
            core.add_listener_local()
                .error(move |id, _seq, res, message| {
                    log::error!("[audio-native] core error id:{id} res:{res}: {message}");
                    if id == 0
                        && let Ok(mut failed) = failed.lock()
                    {
                        *failed = true;
                        emit_change(&error_tx);
                        if let Some(main_loop) = loop_on_error.upgrade() {
                            main_loop.quit();
                        }
                    }
                })
                .done(move |id, seq| {
                    if id == 0
                        && seq.raw() == pending_seq.get()
                        && let Ok(mut is_ready) = ready.lock()
                    {
                        *is_ready = true;
                        emit_change(&ready_tx);
                    }
                })
                .register(),
        ]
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
    let cmd_devices = Rc::clone(&devices);
    let cmd_device_proxies = Rc::clone(&device_proxies);
    let cmd_core = core.clone();
    let cmd_registry = registry.clone();
    let cmd_created = Rc::clone(&created_nodes);
    let loop_ = main_loop.loop_();
    let managed = RefCell::new(HashMap::new());
    let cmd_attached = cmd_rx.attach(loop_, move |command| {
        if let NativeCommand::Cable {
            output,
            input,
            connect,
        } = command
        {
            if let Err(e) =
                graph
                    .borrow()
                    .edit(&cmd_core, &cmd_registry, output, input, connect, false)
            {
                log::warn!("[patchbay] cable edit failed: {e}");
            }
            return;
        }
        if let NativeCommand::PresetLinks { desired, additions } = command {
            managed
                .borrow_mut()
                .retain(|pair, (_, _, policy): &mut (_, _, Rc<Cell<bool>>)| {
                    let keep = desired.contains(pair);
                    policy.set(!keep);
                    keep
                });
            for (a, b) in additions {
                match graph
                    .borrow()
                    .edit(&cmd_core, &cmd_registry, a, b, true, true)
                {
                    Ok(Some(proxy)) => {
                        use pw::proxy::ProxyT;
                        let policy = Rc::new(Cell::new(false));
                        let marker = policy.clone();
                        let bound = bound_links.clone();
                        let listener = proxy
                            .upcast_ref()
                            .add_listener_local()
                            .bound(move |id| {
                                bound.borrow_mut().insert(id, ((a, b), marker.clone()));
                            })
                            .register();
                        managed
                            .borrow_mut()
                            .insert((a, b), (listener, proxy, policy));
                    }
                    Ok(None) => {}
                    Err(e) => log::warn!("[patchbay] preset cable: {e}"),
                }
            }
            return;
        }
        handle_command(
            command,
            &cmd_nodes,
            &cmd_proxies,
            &cmd_metadata,
            &cmd_effective,
            &cmd_devices,
            &cmd_device_proxies,
            &cmd_core,
            &cmd_registry,
            &cmd_created,
        );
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
    drop(device_proxies);
    drop(created_nodes);
    drop(metadata_proxies);
    drop(node_listeners);
    drop(metadata_listeners);
    drop(graph_listener);
    drop(nodes_registry_listener);
    drop(devices_registry_listener);
    drop(metadata_registry_listener);
    drop(core_listeners);
    drop(failed);
    Ok(())
}

/// Execute one command on the mainloop thread.
#[allow(clippy::too_many_arguments)]
fn handle_command(
    command: NativeCommand,
    nodes: &Rc<RefCell<HashMap<u32, NodeState>>>,
    proxies: &Rc<RefCell<HashMap<u32, Node>>>,
    default_metadata: &Rc<RefCell<Option<Metadata>>>,
    effective: &tokio::sync::watch::Sender<EffectiveDefaults>,
    devices: &Rc<RefCell<HashMap<u32, DeviceState>>>,
    device_proxies: &Rc<RefCell<HashMap<u32, pw::device::Device>>>,
    core: &pw::core::CoreRc,
    registry: &pw::registry::RegistryRc,
    created_nodes: &Rc<RefCell<Vec<Node>>>,
) {
    let write_route = |name: &str, props: &[u8]| -> bool {
        let ns = nodes.borrow();
        let ds = devices.borrow();
        let ps = device_proxies.borrow();
        let Some(n) = ns.values().find(|n| n.name == name) else {
            return false;
        };
        let (Some(id), Some(index), Some(port)) =
            (n.card_global_id, n.profile_device, n.active_port.as_ref())
        else {
            return false;
        };
        let Some(route) = ds.get(&id).and_then(|d| d.routes.get(port)) else {
            return false;
        };
        let Some(proxy) = ps.get(&id) else {
            return false;
        };
        let bytes = build_route_with_props(route.index, &[index], Pod::from_bytes(props));
        let Some(pod) = Pod::from_bytes(&bytes) else {
            return false;
        };
        proxy.set_param(ParamType::Route, 0, pod);
        proxy.enum_params(0, Some(ParamType::Route), 0, u32::MAX);
        true
    };
    match command {
        NativeCommand::Cable { .. } | NativeCommand::PresetLinks { .. } => {
            unreachable!("handled with graph mirror")
        }
        NativeCommand::SetVolume {
            node_name,
            ui_volume,
        } => {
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
            if write_route(&node_name, &data) {
                return;
            }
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
            if write_route(&node_name, &data) {
                return;
            }
            if let Some(pod) = Pod::from_bytes(&data) {
                node.set_param(ParamType::Props, 0, pod);
            } else {
                log::error!("[audio-native] set-mute: built pod invalid");
            }
        }
        NativeCommand::SetProfile {
            card_name,
            profile_name,
        } => {
            let devices_guard = devices.borrow();
            let Some((card_global, index)) = devices_guard.iter().find_map(|(id, card)| {
                (card.name == card_name)
                    .then(|| card.profiles.get(&profile_name).copied())
                    .flatten()
                    .map(|index| (*id, index))
            }) else {
                log::warn!(
                    "[audio-native] set-profile: unknown card {card_name} or profile {profile_name}"
                );
                return;
            };
            let data = build_profile_pod(index);
            drop(devices_guard);
            match Pod::from_bytes(&data) {
                Some(pod) => {
                    if let Some(device) = device_proxies.borrow().get(&card_global) {
                        device.set_param(ParamType::Profile, 0, pod);
                    } else {
                        log::warn!("[audio-native] set-profile: unbound device {card_name}");
                    }
                }
                None => log::error!("[audio-native] set-profile: built pod invalid"),
            }
        }
        NativeCommand::SetPort {
            node_name,
            port,
            reply,
        } => {
            let lookup = nodes
                .borrow()
                .iter()
                .find(|(_, state)| state.name == node_name)
                .map(|(id, state)| {
                    (
                        *id,
                        state.card_global_id,
                        state.is_output,
                        state.profile_device,
                    )
                });
            let Some((_node_global, Some(card_global), is_output, Some(index))) = lookup else {
                let _ = reply.send(Err(format!("no addressable card route for {node_name}")));
                return;
            };
            let route = devices
                .borrow()
                .get(&card_global)
                .and_then(|card| {
                    card.routes.get(&port).filter(|route| {
                        route.direction_input != is_output
                            && (route.devices.is_empty() || route.devices.contains(&index))
                    })
                })
                .cloned();
            let Some(route) = route else {
                let _ = reply.send(Err(format!("unknown route {port} for {node_name}")));
                return;
            };
            let data = build_route_pod(route.index, &[index]);
            match Pod::from_bytes(&data) {
                Some(pod) => {
                    if let Some(device) = device_proxies.borrow().get(&card_global) {
                        device.set_param(ParamType::Route, 0, pod);
                        let _ = reply.send(Ok(()));
                    } else {
                        let _ = reply.send(Err("unbound device".into()));
                    }
                }
                None => {
                    let _ = reply.send(Err("invalid route pod".into()));
                }
            }
        }
        NativeCommand::CreateNullSink {
            node_name,
            description,
        } => {
            let mut props = pw::properties::PropertiesBox::new();
            props.insert("factory.name", "support.null-audio-sink");
            props.insert("node.name", node_name.as_str());
            props.insert("node.description", description.as_str());
            props.insert("media.class", "Audio/Sink");
            props.insert("audio.position", "FL,FR");
            match core.create_object::<Node>("adapter", &props) {
                Ok(node) => {
                    created_nodes.borrow_mut().push(node);
                    log::info!("[audio-native] created virtual sink {node_name}");
                }
                Err(e) => log::error!("[audio-native] failed to create {node_name}: {e}"),
            }
        }
        NativeCommand::DestroyNode { node_name } => {
            let global_id = nodes
                .borrow()
                .iter()
                .find(|(_, state)| state.name == node_name)
                .map(|(id, _)| *id);
            match global_id {
                Some(global_id) => {
                    registry.destroy_global(global_id);
                    log::info!("[audio-native] destroyed node {node_name}");
                }
                None => log::warn!("[audio-native] destroy: unknown node {node_name}"),
            }
        }
        NativeCommand::SetDefault {
            node_name,
            is_output,
            reply,
        } => {
            let value = serde_json::json!({ "name": node_name }).to_string();
            // WirePlumber owns default.audio.* (effective policy). User selection
            // belongs in default.configured.audio.*, just as with wpctl set-default.
            let key = if is_output {
                "default.configured.audio.sink"
            } else {
                "default.configured.audio.source"
            };
            let guard = default_metadata.borrow();
            match guard.as_ref() {
                Some(metadata) => {
                    metadata.set_property(0, key, Some("Spa:String:JSON"), Some(&value));
                    if reply.send(Ok(effective.subscribe())).is_err() {
                        log::debug!("default request expired");
                    }
                }
                None => {
                    if reply
                        .send(Err(anyhow!("WirePlumber default metadata unavailable")))
                        .is_err()
                    {
                        log::debug!("default request expired");
                    }
                }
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
        let final_ids: Vec<_> = backend
            .snapshot()
            .sinks
            .iter()
            .map(|d| d.id.clone())
            .collect();
        eprintln!("[diag] final sink ids: {final_ids:?}");
        assert!(
            matched,
            "snapshot reflected the new volume; got {:?}",
            backend
                .snapshot()
                .sinks
                .iter()
                .find(|d| d.id == "waft_test")
                .map(|d| d.volume)
        );
        drop(backend);
    }

    /// Build a full Route param pod (test fixture covering every field the
    /// parser reads).
    fn build_full_route_pod_fixture() -> Vec<u8> {
        use std::mem::MaybeUninit;

        let mut data = Vec::with_capacity(256);
        let mut builder = pw::spa::pod::builder::Builder::new(&mut data);
        let mut frame = MaybeUninit::uninit();
        // SAFETY: frame popped before `data` is read.
        unsafe {
            builder
                .push_object(
                    &mut frame,
                    pw::spa::sys::SPA_TYPE_OBJECT_ParamRoute,
                    pw::spa::sys::SPA_PARAM_Route,
                )
                .expect("push object frame");
        }
        builder
            .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_index, 0)
            .expect("prop");
        builder.add_int(1).expect("index");
        builder
            .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_direction, 0)
            .expect("prop");
        builder.add_int(1).expect("direction Output");
        builder
            .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_name, 0)
            .expect("prop");
        builder.add_string("hdmi-output-1").expect("name");
        builder
            .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_description, 0)
            .expect("prop");
        builder
            .add_string("HDMI / DisplayPort 2")
            .expect("description");
        builder
            .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_available, 0)
            .expect("prop");
        builder.add_int(2).expect("available yes");
        builder
            .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_devices, 0)
            .expect("prop");
        let devices = [7i32];
        // SAFETY: contiguous i32 slice.
        unsafe {
            builder
                .add_array(4, pw::spa::sys::SPA_TYPE_Int, 1, devices.as_ptr().cast())
                .expect("devices array");
        }
        builder
            .add_prop(pw::spa::sys::SPA_PARAM_ROUTE_info, 0)
            .expect("prop");
        let mut info_frame = MaybeUninit::uninit();
        // SAFETY: frame popped before `data` is read.
        unsafe {
            builder
                .push_struct(&mut info_frame)
                .expect("push struct frame");
        }
        builder.add_int(4).expect("info count");
        builder.add_string("port.type").expect("key");
        builder.add_string("hdmi").expect("value");
        builder.add_string("device.product.name").expect("key");
        builder.add_string("LS49AG95").expect("value");
        // SAFETY: pushed above, not moved since.
        unsafe {
            builder.pop(info_frame.assume_init_mut());
        }
        // SAFETY: pushed above, not moved since.
        unsafe {
            builder.pop(frame.assume_init_mut());
        }
        data
    }

    #[test]
    fn route_pod_round_trips() {
        let data = build_full_route_pod_fixture();
        let pod = Pod::from_bytes(&data).expect("fixture pod");
        let route = parse_route_pod(pod).expect("route parsed");
        assert_eq!(route.index, 1);
        assert!(!route.direction_input);
        assert_eq!(route.name, "hdmi-output-1");
        assert_eq!(route.description, "HDMI / DisplayPort 2");
        assert_eq!(route.available, Some(true));
        assert_eq!(route.devices, vec![7]);
        assert_eq!(route.port_type.as_deref(), Some("HDMI"));
        assert_eq!(route.product_name.as_deref(), Some("LS49AG95"));
    }

    #[test]
    fn write_pods_round_trip_through_parser() {
        // Route write pod: parse back index/devices from the object fields.
        let data = build_route_pod(1, &[7, 8]);
        let pod = Pod::from_bytes(&data).expect("built pod");
        let obj = pod.as_object().expect("object");
        assert_eq!(obj.type_(), SpaTypes::ObjectParamRoute);
        let mut index = None;
        let mut devices = None;
        for prop in obj.props() {
            match prop.key().0 {
                k if k == pw::spa::sys::SPA_PARAM_ROUTE_index => index = pod_i32(prop.value()),
                k if k == pw::spa::sys::SPA_PARAM_ROUTE_devices => {
                    devices = pod_i32_array(prop.value());
                }
                _ => {}
            }
        }
        assert_eq!(index, Some(1));
        assert_eq!(devices, Some(vec![7, 8]));

        // Profile write pod.
        let data = build_profile_pod(3);
        let pod = Pod::from_bytes(&data).expect("built pod");
        let parsed = parse_profile_pod(pod);
        assert_eq!(parsed, Some((3, String::new())));
    }

    #[test]
    fn pulse_port_type_matches_pactl_names() {
        assert_eq!(
            pulse_port_type("hdmi-output-1", Some("hdmi")).as_deref(),
            Some("HDMI")
        );
        assert_eq!(
            pulse_port_type("displayport-output-0", Some("displayport")).as_deref(),
            Some("DisplayPort")
        );
        assert_eq!(
            pulse_port_type("iec958-stereo-input", Some("spdif")).as_deref(),
            Some("SPDIF")
        );
        assert_eq!(
            pulse_port_type("analog-output-lineout", Some("analog")).as_deref(),
            Some("Line")
        );
        assert_eq!(
            pulse_port_type("analog-output-headphones", Some("analog")).as_deref(),
            Some("Headphones")
        );
        assert_eq!(
            pulse_port_type("analog-output-headset", Some("analog")).as_deref(),
            Some("Headset")
        );
        assert_eq!(
            pulse_port_type("analog-output-speaker", Some("analog")).as_deref(),
            Some("Speaker")
        );
        assert_eq!(
            pulse_port_type("analog-input-mic", Some("analog")).as_deref(),
            Some("Mic")
        );
        assert_eq!(pulse_port_type("anything", None), None);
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
