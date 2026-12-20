# Audio Plugin

Volume control with device selection for PulseAudio and PipeWire systems.

## Purpose

Exposes audio output (sink) and input (source) devices as entities, allowing the overlay to display volume sliders and device selectors. Monitors audio state changes and pushes updates when state changes.

## Backends

Selection order (stage 6 of the audio-native-backend plan): **native -> pactl -> wpctl**.

1. **native** (default) - used whenever the PipeWire socket is reachable, which is the
   case on every PipeWire desktop. Speaks PipeWire natively via `pipewire-rs` (see the
   backend description below). All CLI parsers remain available (owner decision D1);
   parsing debt exists only where no native API exists.
2. **pactl** - selected when the PipeWire socket is unreachable (PulseAudio-only
   systems) or the native backend fails to start. Full card and virtual-device support.
3. **wpctl** - last resort when `pactl` is unavailable or produces no devices (minimal
   PipeWire setup without a working PulseAudio compat layer).

`WAFT_AUDIO_BACKEND=native|pactl|wpctl` overrides the order explicitly: `pactl`/`wpctl`
skip the native backend, `native` forces the attempt (with a warning and CLI fallback on
failure).

- **native backend**: `pipewire-rs` with a dedicated PipeWire mainloop thread;
  registry/param/metadata events push state (no polling, no CLI parsing). Volumes use
  the same cubic scale as wpctl; device labels/types come from card routes (stage 4
  enrichment: HDMI monitors show their EDID product name, jack vs hdmi vs pci
  connections); actions write node Props, WirePlumber default metadata, and device
  params natively; virtual devices are null-sink nodes on the daemon's own connection.
  Parity with the CLI backends is enforced by the backend A/B harness
  (`backend_ab`, live test `live_backend_ab_and_action_parity`).
- **pactl backend**: real-time events via `pactl subscribe`; state from `pactl list`.
- **wpctl backend**: state from `wpctl status` snapshots; live changes detected via a `pw-dump --monitor` trigger stream (PipeWire-native, no polling). Each change triggers one fresh snapshot. Requires `pw-dump` from the PipeWire tools; without it the plugin warns and keeps one-shot startup state.

## Entity Types

### `audio-device`

One entity per audio device (both outputs and inputs).

| Field | Type | Description |
|-------|------|-------------|
| `name` | `String` | Human-readable device label |
| `icon` | `String` | Primary icon name (e.g. `audio-speakers-symbolic`) |
| `connection_icon` | `Option<String>` | Secondary icon for connection type (e.g. `bluetooth-symbolic`) |
| `volume` | `f64` | Volume level, 0.0 to 1.0 |
| `muted` | `bool` | Whether the device is muted |
| `default` | `bool` | Whether this is the default device |
| `kind` | `AudioDeviceKind` | `Output` or `Input` |

| `virtual_device` | `bool` | Whether this is a waft-managed virtual device |
| `sink_name` | `Option<String>` | Internal pactl sink/source name (for virtual device actions) |

### Actions

| Action | Params | Description |
|--------|--------|-------------|
| `refresh-status` | none | Refresh current audio device and card state |
| `set-volume` | `{ "value": 0.75 }` | Set volume (0.0 to 1.0) |
| `toggle-mute` | none | Toggle mute state |
| `set-default` | none | Set as default device |
| `create-sink` | `{ "label": "Display Name" }` | Create a virtual null-sink output device |
| `remove-sink` | `{ "sink_name": "waft_name" }` | Remove a virtual null-sink device |
| `create-source` | `{ "label": "Display Name" }` | Create a virtual null-source input device |
| `remove-source` | `{ "source_name": "waft_name" }` | Remove a virtual null-source device |

### URN Format

```
audio/audio-device/{device-name}
```

Virtual devices use URN `audio/audio-device/{sink_name}` where `sink_name` is the auto-generated `waft_`-prefixed name.

## System Interface

Uses the `pactl` command-line tool to interact with PulseAudio or PipeWire-Pulse. No direct D-Bus connection is required.

- `pactl list sinks` / `pactl list sources` -- enumerate devices
- `pactl list cards` -- card port info for display labels
- `pactl get-default-sink` / `pactl get-default-source` -- default device
- `pactl set-sink-volume` / `pactl set-source-volume` -- adjust volume
- `pactl set-sink-mute` / `pactl set-source-mute` -- mute control
- `pactl set-default-sink` / `pactl set-default-source` -- switch default
- `pactl subscribe` -- real-time event monitoring
- `pactl load-module` / `pactl unload-module` -- virtual device module management
- `pactl list modules short` -- list loaded modules for startup reconciliation

### Native PipeWire patchbay (`audio-graph`)

In **Settings → Audio**, select an output socket and then an input socket to toggle that cable. This edits the live graph, not the default playback or capture device. The native backend writes the configured WirePlumber default separately and observes the effective default from metadata.

**Save routing preset** records endpoint routes. By default a hardware endpoint is matched using its available identity (Bluetooth address or serial, model, label and direction), not the PipeWire object ID, USB port or Bluetooth adapter. **Match this device’s connection** additionally requires its reported connection path. Enable exact connections to capture intermediate nodes and port names instead of reconstructing routes between endpoints. A preset can reconnect existing bus ports; it does not install or launch third-party bus software.

Automatic recall is opt-in per hardware setup. An unrecognized setup does not by itself select a different preset. Missing endpoints can join later; live manual edits are not continually reversed. Presets are stored under `$XDG_CONFIG_HOME/waft/audio-patchbay.json` (normally `~/.config/waft/audio-patchbay.json`). Once started, the audio plugin stays active for background recall with Settings closed.

## Dependencies

- **pactl** -- PulseAudio command-line tool (also works with PipeWire-Pulse); preferred backend
- **wpctl** -- WirePlumber CLI; fallback backend for PipeWire-only setups
- **pw-dump** -- PipeWire tools; change monitoring for the wpctl backend

## Configuration

```toml
[[plugins]]
id = "audio"

[[plugins.virtual_devices]]
module_type = "null-sink"
sink_name = "waft_virtual_mic"
label = "Virtual Microphone"

[[plugins.virtual_devices]]
module_type = "null-source"
sink_name = "waft_virtual_source"
label = "Virtual Source"
```

### Virtual Devices

Virtual audio devices (null sinks and null sources) are managed through the settings UI or entity actions. Each device is persisted in two locations:

1. **`~/.config/waft/config.toml`** -- source of truth under the `[[plugins.virtual_devices]]` section
2. **`~/.config/pulse/default.pa`** -- `load-module` lines marked with `# waft-managed` so PulseAudio recreates them without waft running

On startup, the plugin reads the TOML config and reconciles with currently loaded PulseAudio modules. Missing devices are recreated via `pactl load-module`. The `default.pa` file is synced after every create/delete operation.

Sink names are auto-generated from user labels: lowercase, non-alphanumeric replaced with `_`, consecutive underscores collapsed, prefixed with `waft_`. Uniqueness is ensured by appending `_2`, `_3`, etc.

**PipeWire note:** PipeWire ignores `~/.config/pulse/default.pa`. On PipeWire systems, the TOML config plus waft startup reconciliation handles virtual device restoration.

### Backends

The plugin selects a backend at startup:

1. **native** (opt-in) -- set `WAFT_AUDIO_BACKEND=native` to use the PipeWire-native
   backend (`pipewire-rs`, dedicated mainloop thread, push-driven state). Stages 1-2 of
   the audio-native-backend plan (`docs/plans/audio-native-backend-plan.md`): device
   list, volumes (cubic scale, identical to wpctl), mute, defaults, and live change
   events (registry/param/metadata pushes, coalesced) are mirrored from PipeWire;
   device actions (set-volume, toggle-mute, set-default) write node Props and the
   WirePlumber default metadata natively; card routes (ports) and profiles are
   mirrored from device params, so labels/type/connection match the pactl path
   (HDMI monitors get their EDID product name) and `set-profile`/
   `set-sink-port`/`set-source-port` write device params natively. Virtual
   devices are created/destroyed as null-sink nodes on the daemon's PipeWire
   connection (persisted in the same config; recreated at startup if missing)
   and their monitor sources are synthesized to match the pactl path's input
   view.
2. **pactl** -- full feature set (cards, ports, virtual devices) via the PulseAudio
   compat layer (`pipewire-pulse` on PipeWire systems).
3. **wpctl** -- fallback when `pactl` is unusable but PipeWire tools are present.

On PulseAudio-only systems the native backend cannot connect (no PipeWire socket) and the
plugin automatically uses `pactl`. Requires `libpipewire` at runtime (present wherever
PipeWire is installed) and `libpipewire-0.3` dev headers at build time.
