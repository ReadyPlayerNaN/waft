# Live regression: audio sliders/controls missing on PipeWire-only setups

Split from the combined "Live regression triage" entry in `TODO.md`.

## Resolution: VISIBILITY RESOLVED 2026-08-06 (a59e335); gaps CLOSED 2026-12-03

The original regression ("missing sliders where `pactl` is unusable") was fixed on
2026-08-06 in `a59e335`, which added the wpctl backend (`plugins/audio/src/wpctl.rs`,
+250 lines) with one-shot snapshot fallback in the audio daemon.

**Implemented this pass (closes the two tracked gaps):**

1. **Silent-empty pactl path fixed.** `reload_sinks`/`reload_sources` in
   `plugins/audio/bin/waft-audio-daemon.rs` now log every reload failure (they previously
   swallowed `pactl list`/`get-default-*` errors into empty state). On startup, a pactl
   backend that produced zero output and input devices while `wpctl` is available
   automatically falls back to the wpctl backend (with a logged warning) instead of
   publishing an empty audio panel.
2. **wpctl backend is now live.** `wpctl::subscribe_changes()` spawns `pw-dump
   --monitor` (PipeWire-native, always present wherever wpctl is) and delivers one
   trigger event per observed change; the monitor task coalesces each burst into a
   single authoritative `wpctl status` re-snapshot and notifies. Event-driven — no
   polling loop, per the design principle. Without `pw-dump` the plugin warns and keeps
   the one-shot startup behavior. Monitor output is never parsed; state still comes
   only from `wpctl status` snapshots.

**Verification:**

- `pw-dump --monitor` measured reacting instantly to a volume change (15,515 lines per
  tweak — used purely as a trigger, never parsed).
- New tests (skip gracefully where PipeWire tools are absent, so CI stays green):
  `wpctl::tests::subscribe_changes_delivers_events_when_pipewire_tools_present` and
  `tests::wpctl_reload_populates_devices_when_pipewire_session_present` (exercises the
  exact state mapping the monitor task runs after every change).
- The end-to-end wpctl monitor path could not run on the verification machine (its
  healthy pactl backend takes precedence by design); the trigger, event delivery, and
  snapshot mapping are verified individually as above.

Plugin README updated with the backend selection and dependency notes.

## Live verification of the original symptom (2026-12-03)

On this machine `pactl info` exits 0 and the daemon serves healthy `audio-device`
entities with a flagged default output — the pactl path is working; the wpctl-only
scenario could not be reproduced here.

## Original analysis (retained for the record)

**Failure path A — pactl selected but half-broken.** If a PulseAudio compat server
exists but is partially broken, `pactl info` can succeed while `pactl list sinks` /
`pactl subscribe` fail:

- The initial reloads swallow every error: `reload_all_state` uses
  `if let Ok(sinks) = ...` / `if let Ok(default) = ...` patterns (bin, ~lines 191–230).
  A failing `pactl list` silently yields zero devices — no log, no retry, no fallback
  to wpctl.
- The event monitor path does the same
  (`get_card_port_info().await.unwrap_or_default()`), and `pactl::subscribe_events`
  failure is only a `warn!`.

Result: plugin is Running, publishes no `audio-device` entities, overview renders no
sliders, and nothing explains why. This violates the project's own prevent-silent-hangs
rules (`let _ =` on fallible ops / error swallowing).

**Failure path B — wpctl backend selected but not live.** With no (working) pactl,
the wpctl backend engages (this is the part `a59e335` shipped):

- `wpctl::snapshot()` parses `wpctl status --name` once at startup (default devices
  detected via the `*` marker, `plugins/audio/src/wpctl.rs` ~line 146).
- There is **no live event stream**: `plugins/audio/bin/waft-audio-daemon.rs`
  (~lines 1005–1011) — `AudioBackend::Wpctl => warn!("wpctl backend active: live event
  subscription unavailable")`. The plugin never re-snapshots afterwards. Volume/mute
  changes from any external tool are invisible to waft for the whole session, and
  initial state is only as fresh as the startup snapshot.

**UI gating**: `crates/overview/src/components/audio_sliders.rs` renders sliders only
for **default** devices (see its test comment "Audio sliders only render for default
devices"). If the snapshot produced no device flagged default, no slider renders at all.

## Hypotheses (retained for the record)

1. Affected setups hit failure path A (pactl present-but-broken silently emptying state).
2. Some setups hit path B and get one-shot sliders that never update — perceived as
   "missing controls" after the first change, or empty if the single startup snapshot
   raced PipeWire startup.

## Reproduction / diagnostics (if the silent-empty path is suspected again)

On an affected setup:

1. `pactl info; echo $?` — is pactl present and succeeding?
2. `wpctl status` — does the parse input exist and contain the expected sections?
3. `waft query audio-device` — how many entities does the daemon hold? Are any marked
   default?
4. Daemon logs: "no working pactl/wpctl audio backend available", "wpctl backend active:
   live event subscription unavailable", or nothing (silent-empty path A).
5. Change volume with `wpctl set-volume @DEFAULT_AUDIO_SINK@ 50%` and re-run `waft query
   audio-device` — confirms the no-live-update gap on path B.

## Fix direction (for the two remaining gaps)

1. **No silent-empty state.** If the selected backend's reload yields zero devices or
   errors, log it, and re-evaluate backend availability (fall back to wpctl) instead of
   staying on a dead pactl. Follow the prevent-silent-hangs rules.
2. **Live updates without polling** (project rule: NO POLLING — sleep to next event
   boundary). wpctl has no subscribe mode; the systemic fix is a PipeWire-native event
   source (WirePlumber D-Bus API or a PipeWire monitor), which also retires the
   `wpctl status` text parsing listed in `docs/analysis/code-review-findings.md` P2.4.
   Until then, wpctl at minimum needs a documented, bounded re-snapshot trigger so state
   is not frozen for the session.
3. **Surface degradation**: publish a status/errors hint (e.g. on the plugin-status
   entity) when no backend or a degraded backend is in use, so the UI can explain a
   missing slider.

## Acceptance

- On a pactl-less PipeWire system: sliders render from wpctl state and follow external
  volume/mute changes within event latency (no polling loop).
- On a broken-pactl system: the plugin either falls back to wpctl or logs a clear
  degradation reason; never silently-empty.
- Workspace tests stay green; parsing fixtures extended for the affected `wpctl status`
  shapes observed in diagnostics.
