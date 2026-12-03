# Audio plugin: native PipeWire backend (P2.4 audio slice)

## Status

APPROVED (2026-12-03). D1 resolved: **all three backends stay** — native is preferred on
PipeWire systems, wpctl/pactl remain for PulseAudio-only systems (where no native API
exists) and as fallbacks. D2 resolved: libpipewire-0.3 dev headers accepted (present:
1.6.11).

## Goal

Replace the audio plugin's CLI text parsers (`pactl.rs` 1,470 lines, `wpctl.rs` 308 lines,
~1,220 lines of their tests) with a single native PipeWire backend built on `pipewire-rs`.
One systemic state source instead of two fragile parsers. Eliminates the pactl/wpctl
format- and locale-drift class and the dual-backend selection logic in the daemon bin.

Note: the findings doc suggested "WirePlumber" as the native API. WirePlumber has no public
IPC API (it is a C management library; `wpctl` itself speaks PipeWire native underneath).
The practical Rust-native API is `pipewire-rs` (official bindings, MIT, used by GNOME tooling).

## Parity inventory (everything the plugin does today)

State published (`audio-device` entities + defaults):

| Today (CLI)                        | Native PipeWire                                        |
|------------------------------------|--------------------------------------------------------|
| sinks/sources list, name, id       | Node registry, `media.class=Audio/Sink|Source`, `node.name`/`node.description` |
| muted, volume (0..1)               | Node `Props` param: `mute`, `volume`, `channelVolumes` |
| active (default) flag              | `metadata` name `default`, keys `default.audio.sink` / `default.audio.source` |
| card profiles (`get_card_port_info`) | Device `EnumProfile`/`Profile` params                 |
| card ports                         | Device `EnumRoute`/`Route` params                      |
| change events                      | `pw-dump --monitor` as trigger (never parsed)          | → registry `global changed/removed` + `params changed` + metadata `changed` (push, no polling) |

Actions:

| Action                                  | Native mapping                                        |
|-----------------------------------------|-------------------------------------------------------|
| `set-volume`, `toggle-mute` (device)    | Node `Props` set (`volume`/`mute`)                    |
| `set-default` (device)                  | metadata `default.audio.sink`/`source` set            |
| `set-profile` (card)                    | Device `Profile` param set                            |
| `set-sink-port` / `set-source-port`     | Device `Route` param set (device, index)              |
| `create-sink`/`create-source`/`create-duplex` | core `create_object("adapter", {factory.name: support.null-audio-sink, ...})` (same mechanism pactl's `module-null-sink` and wpctl use) |
| `remove-sink`/`remove-source`           | destroy the node proxy                                |

Volume scaling parity: CLI backends apply the tools' cubic user scale; native
`channelVolumes` are linear. The backend must apply the same cubic mapping
(`wpctl` semantics) so slider feel and entity values are unchanged.

## Threading design (new boundary, plugin-local)

`pipewire-rs` requires its own mainloop. The plugin (tokio) gets:

- one dedicated OS thread running the PipeWire mainloop (owning registry, metadata,
  device proxies, command application);
- state mirrored out via `flume`/`watch` channels (event -> tokio `EntityNotifier`);
- commands in via an mpsc command channel executed on the PipeWire thread
  (sync round-trip for action results).

All native code lives in one module (`plugins/audio/src/pipewire_backend.rs`); the daemon
bin keeps the existing `AudioBackend` enum shape (`Native` replaces `Pactl`/`Wpctl`).

## Stages

1. **Skeleton** - DONE (this commit): mainloop thread + registry scan -> snapshot ->
   `AudioDevice` vec; `AudioBackend::Native` opt-in via `WAFT_AUDIO_BACKEND=native`.
   Live-verified against the session PipeWire: device names, cubic volumes (0.25/0.39
   matching wpctl), mute flags, and defaults all exact; ALSA `volume` scalar stays 1.0
   so `channelVolumes` is authoritative (fallback order: channelVolumes -> volume).
   Volumes read from raw SPA pods (header + body), Props param pod type checked as
   `SPA_TYPE_Object` with subtype `SPA_TYPE_OBJECT_Props`.
2. **Events** - DONE: `NativeBackend::subscribe_changes()` delivers a coalesced
   event per change burst (try_send on a bounded channel; drops under pressure -
   the snapshot mirror is already current when the event fires). Daemon runs
   `monitor_native_events` (drain burst -> reload_all -> notify), mirroring the
   wpctl monitor. Live-verified: change event ~50 ms after a volume change on
   the real session; partial info updates (no media.class) no longer evict
   known nodes (eviction only via global_remove).
3. **Actions** - DONE: `NativeCommand` (SetVolume/SetMute/SetDefault) rides the
   `pw::channel` into the mainloop thread and executes against the bound node
   proxies (`set_param` with a hand-built Props pod: `channelVolumes` array at
   the node's channel count, matching wpctl's wire behavior; scalar untouched)
   or the default metadata (`{"name": ...}` as `Spa:String:JSON`). Commands are
   fire-and-forget; confirmation arrives via the param push -> change event
   path. `build_props_pod` is round-trip unit-tested through the raw parser.
   Live-verified end-to-end: SetVolume on the waft_test sink updates the mirror
   to the new cubic value via the command path. Set-default changes session
   routing and is therefore not exercised live (code path matches wpctl's
   metadata write). Note: this stage introduced the module's `unsafe_code`
   allow - libspa pod builders/readers are FFI; confined to this module with
   round-trip tests on both directions.
4. **Cards**: profiles + ports (Device params) - DONE: card devices are bound
   and their `EnumRoute`/`Route`/`EnumProfile`/`Profile` params parsed into a
   `DeviceState` mirror. A `refresh_derived` pass recomputes every node's
   route-derived fields (active port, pulse-style port type via
   `pulse_port_type`, HDMI monitor product-name labels, port args for
   `compute_device_type`/`compute_connection_type`) before each publish -
   the pactl-quality enrichment the plan called for; the wpctl path never
   had it (`wpctl inspect` enrichment passes `None` port types), so the HDMI
   sink now labels as the monitor's EDID product name and reports
   connection `hdmi`. Card actions dispatch natively: `set-profile` writes
   the Profile param, `set-sink-port`/`set-source-port` write the Route
   param (index/device/devices/save, ground-truthed from pw-dump); pactl
   stays for CLI backends. Round-trip unit tests cover the parsers and
   write pods; live test asserts HDMI label "LS49AG95" + connection "hdmi",
   analog jack, no-op Route write accepted (3/3 passes). Set-profile is not
   exercised live (profile switches reroute session audio).
5. **Virtual devices** - DONE: `CreateNullSink`/`DestroyNode` commands create
   null sinks through the daemon's persistent PipeWire connection (adapter
   factory, `support.null-audio-sink` - same wire props as module-null-sink,
   ground-truthed from pw-dump; a client-created node dies with its client,
   which is why creation lives on the daemon connection). `reconcile_
   virtual_devices_native` recreates persisted devices missing from the
   mirror at startup (module indices do not apply; identity is the node
   name). Create/remove actions dispatch by backend; `default.pa` sync runs
   only for the pactl backend (PipeWire never reads it). Parity for the
   input side: PipeWire has no registry node for a sink monitor, so the
   daemon's native reload synthesizes "Monitor of {label}" sources for
   waft-managed virtual devices (matching what pipewire-pulse exposes to
   `pactl list sources`, volume tracking the sink). Live-verified 3/3:
   create -> sink appears in the mirror with the requested label and
   connection "virtual", destroy -> leaves the mirror, no leftovers on the
   session.
   persistence parity.
6. **Flip** - DONE: the native backend is selected by default whenever
   `NativeBackend::start()` connects to the PipeWire socket (fails fast on
   PulseAudio-only systems, falling back to the CLI chain). `WAFT_AUDIO_
   BACKEND=pactl|wpctl` skips native; `=native` forces the attempt with a
   warning-and-fallback on failure. The entity-level A/B gate (backend_ab)
   was clean on the live session before the flip: parity held on device
   sets, volumes, mutes, and defaults across the ALSA/USB/Bluetooth/HDMI
   devices and the virtual sink; enrichment deltas (EDID labels, hdmi vs
   pci, card-name labels, bluetooth connection where wpctl's inspect is
   empty) are strictly improvements and reported, not failed. Mutation and
   action-parity checks pass: a pactl write is observed by both backends,
   and native/wpctl set-volume land identical linear values verified via
   pw-dump.
   wpctl/pactl remain selected when it is not (PulseAudio-only systems, native connect
   failure). Entity-level A/B (below) must be clean before the flip.
7. **Selection hardening**: backend-selection matrix documented in the plugin README - DONE: matrix documented in plugins/audio/README.md; CLI parsers retained per D1.
   (native -> wpctl -> pactl); CLI parsers are NOT deleted (owner decision D1) — parsing
   debt remains only where no native API exists.

## Verification (per stage + overall)

- Workspace tests + clippy `-D warnings` each stage.
- Pure mapping functions (SPA <-> entity values, cubic scaling) unit-tested.
- **Entity-level A/B** (the data analogue of the VDOM pixel diff): run the CLI backend
  plugin and the native plugin side by side on the live session, snapshot each backend's
  full `get_entities()` JSON at quiescent moments, diff: structure identical, values
  identical (volumes/mute/defaults), defaults identical. Mutating checks: change a volume
  with the desktop UI -> both backends must observe the same new value (also validates the
  event path, not just snapshot).
- Live action parity: perform set-volume/toggle-mute/set-default through each backend and
  verify with an independent observer (`pw-dump` one-shot) that the underlying PipeWire
  state changed identically.

## Risks

- **New native build dependency** (`libpipewire-0.3` dev headers via pkg-config) for the
  plugin crate; CI image needs it; runtime lib is present on every PipeWire desktop (the
  audio stack itself is PipeWire — no runtime gap). See D2.
- pipewire-rs is less battle-tested than libpipewire itself; risk contained to one module,
  behind the backend flag until stage 6.
- Mainloop/tokio bridging mistakes (deadlocks, missed wakeups) — mitigated by the
  prevent-silent-hangs rules (log every loop exit, no `let _ =` on fallible sends).
- Virtual-device edge cases (monitor of a sink, duplex) — kept for stage 5 exactly because
  they are the trickiest; parity verified against the CLI backend's behavior first.

## Owner decisions requested

- ~~D1~~ RESOLVED: keep all backends. Rationale: PulseAudio-only systems have no PipeWire
  socket, so the native backend is impossible there; pactl is the only path. The CLI
  parsers stay as fallbacks and for PulseAudio.
- ~~D2~~ RESOLVED: dev headers accepted (installed: 1.6.11).
