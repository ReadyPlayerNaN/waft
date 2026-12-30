# Daemon verification

Run from the repository root with Spock 0.21.0. The Rust tests replay fixed inputs from the models and export actual observations via `spec/trace.rs`. They use private socket pairs, a synthetic provider or hosted SDK runtime, `/usr/bin/true` for process spawn bookkeeping, and isolated SQLite databases. No desktop services or Rust Spock dependency are required.

```sh
set -e
spock spec/
mkdir -p target
export SPOCK_TRACE_DIR="$(mktemp -d "$PWD/target/spock.XXXXXXXX")"
TMPDIR="$SPOCK_TRACE_DIR" XDG_STATE_HOME="$SPOCK_TRACE_DIR" cargo test --locked --lib \
    -p waft -p waft-client -p waft-plugin-activity -p waft-plugin-notifications \
    -p waft-plugin-networkmanager -p waft-plugin-bluetooth -p waft-plugin-audio \
    -p waft-plugin-awww -p waft-plugin-sunsetr --bin waft-sunsetr-daemon --bin waft-notifications-daemon spock
TMPDIR="$SPOCK_TRACE_DIR" XDG_STATE_HOME="$SPOCK_TRACE_DIR" cargo test --locked --lib \
    -p waft-launcher -p waft-settings --bin waft-settings spock
TMPDIR="$SPOCK_TRACE_DIR" XDG_STATE_HOME="$SPOCK_TRACE_DIR" cargo test --locked --lib \
    -p waft-overview --bin waft-overview -p waft-ui-gtk spock
TMPDIR="$SPOCK_TRACE_DIR" TZ=UTC cargo test --locked -p waft-activity-viewer --bin waft-activity-viewer spock
TMPDIR="$SPOCK_TRACE_DIR" cargo test --locked -p waft-plugin-brightness --bin waft-brightness-daemon spock
TMPDIR="$SPOCK_TRACE_DIR" cargo test --locked -p waft-plugin-niri --lib display::spock
for model in demand activation recovery actions teardown snapshot cleanup activity delivery host panel owners callbacks day_totals interval_recovery title_policy notification_end atomic_panel wifi_scan bluez_tree audio_device audio_cards wifi_scope bluez_charge wpctl_label night_mode night_clock wallpaper_outputs vpn_edit launcher_order launcher_match settings_layout shortcut_edit editor_args empty_search launch_queue timer_calendar timer_environment timer_limit display_pending launcher_unicode launcher_workspaces launch_count launcher_catalog client_gate client_soak config_commit view_rows live_settings phase_span record_policy viewer_edit civil_day notify_choice notify_output notify_state notify_record monitor_probe monitor_rows monitor_config; do
    spock trace "spec/$model.spock" "$SPOCK_TRACE_DIR"/"${model}"_*.ndjson \
        --model "$model" --require-all-actions --require-all-fields-every-state
done
```

- `demand` models two apps and one outstanding stop query. `any_apps` proves subscriber protection, retry cancellation on renewed demand and the last-unsubscribe rule for arbitrary app sets under those assumptions. The traces exercise resubscription on both sides of a stop refusal with one app, forcing the retry deadline due rather than measuring elapsed time.
- `activation` checks the first subscription to a hosted plugin. The trace observes the real plugin callback and the status subscriber's socket, stopping before processing the response to `CanStop`. A count of `-1` means no callback has been observed.
- `recovery` follows one continuously observed URN across five crashes within one window. `spawned` means the daemon recorded a successful spawn, not that a replacement is ready. `signal` is the last notification seen by the client. The model ends at the breaker; it does not cover window rollover, later demand, or hosted backoff.
- `actions` checks three request IDs, two exclusive pairs, completion and a zero timeout. The tests also check the commands and replies. `concurrency` checks reachability separately, since trace replay does not check branching properties.

- `teardown` checks demand across two types of one provider, repeated unsubscribe, and late disconnect events before a stop reply. The trace counts actual `CanStop` commands.
- `snapshot` checks `Status` without subscription for a running `plugin-status` entity, replacement/removal of one ordinary URN, and cache invalidation after a crash. Each read ends at `StatusComplete`.
- `cleanup` checks hosted timeout and caller cancellation, a late reply, failed command delivery and provider disconnect. The traces observe cancellation commands, not completion of plugin-side cleanup. A retry uses a fresh UUID for the same exclusive pair.

- `activity` records synthetic focus, background title, close, lock and idle events. The Rust tests check the current row in an in-memory activity database after resume or unlock. They do not measure durations.
- `panel` checks replacement, dismissal and expiry by ID, group membership and durable order across a real SQLite close/reopen. Expiry is injected at the store boundary; wall-clock scheduling and desktop notifications are not exercised.
- `delivery` feeds daemon frames to the client's `EntityStore`, including reattaching on a fresh socket, removing absent/stale values and checking snapshot ordering with both explicit and derived types. Subscription restoration is driven from `subscribed_types()`, not through desktop activation.
- `host` exercises SDK cancellation and notifier publication while a handler is blocked. The backoff trace injects a supervisor failure and makes the restart timer due; it checks gating rather than elapsed time.
- `owners` traces two clients with independent keys and one departing caller. `any_callers` proves the model's pending, cancelled and replied sets remain disjoint for arbitrary caller counts under the one-request-per-caller assumption.

- `callbacks` registers another listener during dispatch. The traces exercise entity updates, action success, both error callbacks and disconnect. The new listener first runs on the next event.
- `day_totals` compares work and non-work sessions starting before or at local midnight. The test reads the same counters from the open session and after closing it into SQLite at the same instant.

- `interval_recovery` checks that an interrupted close or startup recovery leaves one recoverable copy. Temporary SQLite triggers fail either the history insert or the mirror deletion; recovery then runs with the trigger removed.

- `title_policy` checks that disabling title logging clears the current row and that normal closure and restart respect the policy. Only title presence is traced.

- `notification_end` counts outbound invocation and closure signals for a non-resident notification under delayed actions, expiry and sender retraction. The test stops at the outbound queue, without a desktop bus.
- `atomic_panel` interrupts a SQLite panel replacement after the first row, checks the previous snapshot on restart and retries the write.

- `wifi_scan` observes the adapter and its network entities after an incomplete scan or a scan that finishes after radio shutdown. The fixture starts with a cached connected AP and injects scan results without NetworkManager.
- `bluez_tree` compares synthetic managed objects and ObjectManager signals for `hci1`, `hci10`, and one headset. It checks parent selection and unplug/replug with the adapter announced before its devices.
- `audio_device` removes a synthetic endpoint before volume, mute or default selection. The real action handler must reject stale targets without contacting an audio server.
- `audio_cards` checks sink and source counts across two USB cards whose identifiers share a prefix, using synthetic pactl listings.

- `wifi_scope` checks per-radio SSID selection and the connection target before any D-Bus request. Two synthetic radios see the same SSID at different strengths.
- `bluez_charge` checks Battery1 snapshots, attachment, zero charge, invalidation and removal while Device1 remains present.
- `wpctl_label` distinguishes an asterisk in a node name from the default marker before the numeric ID.
- `night_mode` checks preserved field values while changing editability. `night_clock` checks the follow handler across a malformed UTF-8 time field (valid text with a non-ASCII digit position) and a subsequent valid event.
- `wallpaper_outputs` checks two query rows alongside a diagnostic and an image-to-color change.
- `vpn_edit` checks first-peer edits on a two-peer WireGuard profile and rejection of malformed IPv4 settings. Only counts, preservation and acceptance are traced; no network or profile service is used.

- `launcher_order` compares empty-query command ordering before and after reversing provider order and limiting the result count. `launcher_match` checks agreement between scoring and highlighting, including the prefix bonus, on three equal-length targets.
- `settings_layout` changes window gaps twice in a temporary Niri document and checks that nested shadow and tab options and private file permissions survive both saves.

- `shortcut_edit` checks that changing an unrelated shortcut twice leaves read-only KDL properties and actions intact. `editor_args` round-trips the argument field shared by startup and shortcut editors without starting GTK.
- `empty_search` checks window and command ordering for a query consisting only of a stripped combining mark. `launch_queue` compares queued open requests with cached and saved launch counts after a writer disconnect; it does not assert that a queued app actually started.

- `timer_calendar` checks that the minute-resolution picker retains precise or zoned expressions as custom text. `timer_environment` follows the assignment field through editing and invalid input. `timer_limit` checks CPU and memory validation separately, including non-finite numbers.
- `display_pending` compares outstanding test requests with actual reconciliation callbacks after partial success, disconnect, late failure and repeated disconnect. No display server is used.

- `launcher_unicode` checks original character positions and rendered highlight markup after lowercase expansion. `launcher_workspaces` checks adjacent integer workspace IDs beyond exact floating-point precision, including a one-result cap.
- `launch_count` checks saturation across JSON save/reload cycles. `launcher_catalog` checks project replacement and application availability/removal independently using synthetic project names and an in-memory client store.

- `client_gate` exercises nested transition dispatch, reset inside dispatch, rejected retries and stale completions after reconnect. The gate is shared by Settings and Overview; backend counts stop at callback acceptance.
- `client_soak` samples invariants after batches of rejected actions, subscriber registration, reconnect snapshot eviction and Launcher app-index updates. The last trace checks weak ownership after dropping the store, not process RSS.

- `config_commit` interleaves shortcut and startup edits and forces backup/staging failures on temporary KDL files. It checks stale snapshots at the pre-write check, not arbitrary concurrent writes after it.

- `view_rows` checks the shared search pane selection cache, unsaved Wi-Fi membership, dynamic Settings search entries and Overview's per-adapter Wi-Fi menu projection. These tests exercise reconciliation logic without rendering GTK widgets.
- `live_settings` checks the shared project config writer against Launcher's startup loader, the project subscription on both sides of initial publication, and dark-mode command metadata. The tests inject activity and dark-mode notifications into an in-memory client store, not a live desktop.

- `phase_span` checks the daemon's event-to-SQLite path: idle/resume, lock/unlock, lock taking over idle, and suspend/wake from locked and active. `exact` compares the mirror and full archived spans with synthetic event times, including a threshold change and flush. The clock belongs to the persistence handle, not the public phase enum.
- `record_policy` checks that disabled hints leave no recoverable record, opting out preserves previously archived titles only, and pruning retains intervals ending exactly on or crossing the cutoff.

- `viewer_edit` uses independent SQLite WAL connections in isolated directories. It covers visibility across a writer commit, pruning between selection and editing (notes/categories, tags, grouping), interrupted range deletion, link cleanup, project attribution on split and undo after an intervening recording. The `accepted` flag concerns the selected row, not other surviving rows of a batch.

- `civil_day` runs isolated test processes using the system timezone database. It checks Kathmandu's fractional offset, Santiago's skipped midnight and Havana's repeated midnight. Viewer ranges and deletion select by start day; project reports split at day boundaries. The daemon clips both open and archived time to the current day. Its gap and fold examples are separate traces of the same totals check.

- `notify_choice` compares actual group selection against ordered fixtures for nested regexes, short-circuiting, invalid negative regexes, localized titles and competing groups.
- `notify_output` checks custom group sound decisions under master, DND and sender suppression, plus Overview's critical-toast exception and explicit suppression. No audio or UI is started.

- `notify_state` covers active profile selection, editing without changing identity, deletion fallback, stale startup selection, bad TOML and preserving per-app sounds. The tests use child processes with private config, state and runtime paths for real Settings-style plugin actions.
- `notify_record` observes the recording entity, stopping and restarting a session, private file permissions and failure to open a fresh log. It does not model OS scheduling or durability after a power loss.

- `monitor_probe` covers exact DDC display sections, invalid sections, nested and disconnected DRM connectors, malformed backlight and VCP readings, non-percent VCP maxima, and request validation. The tests use fixture strings and temporary DRM trees, never hardware commands.

- `monitor_rows` exercises Overview's cached display subscription and the Settings connector-group reuse decision on arrival, removal and backend replacement. It checks rollback of unplugged pending edits while keeping other outputs' edits. These tests run without GTK rendering or monitor access.

- `monitor_config` checks Niri mode and scale command arguments, a disabled output with advertised modes, and position preservation across shared KDL edits, backup and backup failure. The display commands are temporary; there is no position action in Waft. Tests do not invoke a compositor.

To regenerate the shortest input sequence for the stale-to-outdated case:

```sh
spock trace gen spec/recovery.spock --model recovery --goal State::escalated \
    --max-depth 10 --limit 1 --inputs-only
```
