# waft

Inobtrusive set of Linux/Wayland/GTK apps intended to control primary system functions from single place.

## Components

### `waft-overview`

Pop up overview panel, that gives summary status of about everything to quickly see the situation report and do minor settings.

* Audio volume
* Bluetooth devices
* Brightness
* Dark mode
* Keyboard layout
* Notifications
* Night Light
* VPN
* Time
* Tiny calendar
* Todays agenda
* Wifi
* Wired network
* ...and more

This app also renders transient notification toasts.

### `waft-settings`

Detailed control center for the entire system.

### `waft-launcher`

Tiny extensible pop up launcher.

### `waft-activity-viewer`

Read-only browser for the opt-in activity log (`~/.local/state/waft/activity.db`): day navigation, active/idle/locked totals, per-app totals, and the raw interval timeline. Tracking itself is enabled in `waft-settings` (Activity) or from the overview tile.

## User and compositor sessions

Notifications belong to the user, not to a display. `waft daemon` can run before a compositor exists. A `waft` startup hook in Niri can run when user services are already listening without replacing their socket. Graphical clients identify their session when connecting; compositor plugins start on demand. Window IDs and connector names are local to the requesting compositor. No global import of a compositor's environment is needed.

`scripts/test-multi-niri.py` tests the observable behavior on a private D-Bus, PTY and two nested Niri compositors without specifying a required number of backend processes. It needs the debug Waft binaries, Niri, headless Mutter, Python GTK bindings, `wtype`, `gapplication`, `gdbus`, and util-linux `script`. Set `TMPDIR` to a private scratch directory for the runtime and logs.

## Architecture

Everything is built around the central daemon (`waft`) that discovers, spawns, and supervises plugins. It routes entity updates and actions between plugins and apps via Unix sockets. The plugins provide data and methods to the UI apps and the apps provide interface to the user.

## Building

```bash
cargo build --workspace
cargo test --workspace
```

## Packaging and releases

AUR package tracks:

- `waft-git` — VCS/source-built package
- `waft-bin` — stable package repackaging prebuilt GitHub Release artifacts

Release automation and AUR publication flow are documented in:

- `docs/release-process.md`

## Running

```bash
# Start the central daemon (or let D-Bus activation start it)
waft

# Start the overlay
waft-overview

# Development: run daemon with plugins from build output
WAFT_DAEMON_DIR=./target/debug waft
```

## Configuration

Configuration is loaded from `~/.config/waft/config.toml`.

```toml
[[plugins]]
id = "plugin::clock"

[[plugins]]
id = "plugin::darkman"

[[plugins]]
id = "plugin::notifications"
toast_limit = 3
disable_toasts = false

[[plugins]]
id = "power"
```

Legacy `[[plugins]] id = "battery"` remains accepted as a config alias for one release cycle.

### Project containers (`[[projects]]`)

Add a project in **Settings → Projects**, then select **Open Project** or
search for it in Waft Launcher. Waft focuses its named Niri workspace,
using the project name by default. If the workspace is missing, Waft
creates it. No Niri config changes are required.

While the workspace is open, Waft remembers the apps whose window app IDs
match installed desktop launchers. It reopens one instance of each when
recreating the workspace, not when switching to an existing one. Unknown
apps, window layout, tabs, documents, and unsaved content are not restored
by Waft. Apps can still use their own session recovery. Waft keeps apps that
have not appeared on the workspace in the snapshot for the next recreation.
Renaming the workspace does not discard the project's saved apps.

Waft can place a newly mapped window when its process belongs to that
restore's systemd scope, without switching you back. Apps activated via
D-Bus or an existing process can run outside the scope and need not inherit
the project's directories. Waft reports unconfirmed placement instead of
moving a window based only on its app ID.

```toml
[[projects]]
name = "demo"                 # slice waft-proj-demo.slice, dirs under ~/.local/share/waft/projects/demo
workspace = "demo-work"       # optional override for the Niri workspace name
browser = ["waterfox", "--profile", "{data_dir}"]   # xdg-open shim target ({data_dir}/{config_dir} expand)
env = { MOZ_APP_REMOTINGNAME = "waterfox-demo" }    # extra environment for every project process
```

**Migrating numeric workspace settings:** Older configurations may specify
`workspace = "2"` (workspace index 2 for `project run` and browser links).
`activate` manages a *named* workspace, so use a nonnumeric name such as
`demo-work` for consistent placement. Browser-link behavior has not changed.

- **CLI**: `waft project activate <name>` (open workspace), `waft project
  run <name> -- <cmd>` (run in the systemd project slice), `waft project ls`,
  and `waft project close <name>`. Browser-link handling still uses the
  separate `project open` shim.
- **Isolated dirs**: project processes get redirected `XDG_CONFIG_HOME`,
  `XDG_DATA_HOME` **and** `XDG_CACHE_HOME` (under the project dir) plus a
  `bin/` first on PATH with the `xdg-open` shim. Browser/link stderr is
  capped-rotated in `log/open.log` (`open.log` -> `open.log.1` at 5 MiB).
- **Attribution**: with at least one project configured, the activity
  plugin resolves the focused window's project from its cgroup and
  records it with intervals (opt-in; no projects configured = no reads).
- **Launcher**: shows the current project pill, offers projects in search
  (Enter opens the container, Ctrl+Enter opens the selected app inside
  the current project).
- **Overview**: shows a current-project card while a project window is
  focused.
- **Activity viewer**: per-project chips, day×project timesheet report
  and CSV export, project filters.

## Plugins

All plugins are standalone daemon binaries implementing the `Plugin` trait from `waft-plugin`. They provide domain entities to the central daemon, which routes updates to subscribed apps.

| Plugin | Binary | Entity Types | Description |
|--------|--------|--------------|-------------|
| basics | *(built into the waft daemon)* | `clock`, `sleep-inhibitor`, `app` | Bundled process hosting clock, caffeine (sleep inhibition via Portal), internal-apps and xdg-apps (launchable entries) — one binary, one connection per hosted plugin |
| darkman | waft-darkman-daemon | `dark-mode` | Dark mode toggle via darkman D-Bus |
| power | waft-power-daemon | `battery`, `power-profile` | Battery status via UPower and power profile management via power-profiles-daemon |
| brightness | waft-brightness-daemon | `display` | Display brightness via brightnessctl/ddcutil |
| keyboard-layout | waft-keyboard-layout-daemon | `keyboard-layout` | Input method display/switch (Niri/Sway/Hyprland/localed) |
| systemd-actions | waft-systemd-actions-daemon | `session` | Lock, logout, reboot, shutdown, suspend |
| bluez | waft-bluez-daemon | `bluetooth-adapter`, `bluetooth-device` | Bluetooth management via BlueZ D-Bus |
| audio | waft-audio-daemon | `audio-device` | Volume sliders and device selection via pactl |
| networkmanager | waft-networkmanager-daemon | `network-adapter`, `wifi-network`, `ethernet-connection`, `vpn` | WiFi/Ethernet/VPN via NetworkManager |
| weather | waft-weather-daemon | `weather` | Weather info via Open-Meteo API |
| notifications | waft-notifications-daemon | `notification`, `dnd` | D-Bus notification server; overview renders toasts and history |
| eds | waft-eds-daemon | `calendar-event` | Calendar integration via Evolution Data Server |
| sunsetr | waft-sunsetr-daemon | `night-light` | Night light control via sunsetr CLI |
| syncthing | waft-syncthing-daemon | `backup-method` | Syncthing service toggle |
| activity | waft-activity-daemon | `activity-status` | Opt-in activity tracking: focus sessions, idle, lock periods into a local SQLite log; browsed by `waft-activity-viewer` |

## Architecture

See [ARCHITECTURE.md](ARCHITECTURE.md) for the full entity-based architecture design.

### Crate Structure

| Crate | Path | Purpose |
|-------|------|---------|
| `waft-protocol` | `crates/protocol/` | Entity types, messages, URN format, transport |
| `waft-plugin` | `crates/plugin/` | Plugin SDK: `Plugin` trait, `PluginRuntime`, `EntityNotifier` |
| `waft` | `crates/waft/` | Central daemon: routing, lifecycle, discovery |
| `waft-overview` | `crates/overview/` | GTK4 overlay app with `WaftClient` |
| `waft-activity-viewer` | `crates/activity-viewer/` | Standalone GTK4 browser for the activity log (read-only SQLite) |
| `waft-ui-gtk` | `crates/waft-ui-gtk/` | GTK4 widget library: `WidgetBase`, dumb widgets (`*Props`/`*Output`) |
| `waft-config` | `crates/config/` | TOML configuration loading |
| `waft-i18n` | `crates/i18n/` | Fluent localization |
| `waft-core` | `crates/core/` | Common types: `Callback`, `DbusHandle` |
| `waft-ipc` | `crates/ipc/` | Legacy widget protocol (being phased out) |

### Communication Flow

```
Plugin (daemon)  <-->  waft (central daemon)  <-->  waft-overview (GTK app)
```

- Plugins provide **entities** (typed domain data) to the daemon
- Apps **subscribe** to entity types and receive push updates
- Actions flow from apps through the daemon to the owning plugin
- Transport: length-prefixed JSON over Unix sockets

### Threading Model

- **GTK widgets** live on the main thread (not `Send`/`Sync`)
- **Plugin daemons** are pure tokio (all `Send + Sync`)
- **GTK-to-daemon writes**: `std::sync::mpsc` + OS thread (bypasses tokio)
- **Daemon-to-GTK reads**: tokio task -> flume -> `glib::spawn_future_local`

## Notification Server

The notifications plugin owns `org.freedesktop.Notifications` on D-Bus and supports:
- Notifications with actions, body, and body-markup
- In-memory storage (not persisted across restarts)
- Action invocation and notification replacement
- Do Not Disturb mode

## External Dependencies

- [darkman](https://darkman.whynothugo.nl/) for dark mode toggling
- [sunsetr](https://github.com/just-paja/sunsetr) for night light control
- [brightnessctl](https://github.com/haikarainen/brightnessctl) / [ddcutil](https://www.ddcutil.com/) for display brightness
- [pactl](https://www.freedesktop.org/wiki/Software/PulseAudio/) (PipeWire/PulseAudio) for audio control

## License

See LICENSE file.
