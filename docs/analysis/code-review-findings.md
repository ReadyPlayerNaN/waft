# Code review findings

Findings from two full-workspace audit passes (build, clippy, tests, git history, CI config,
daemon core, plugin SDK, client stack, highest-risk subsystems). Sorted by priority. Each entry
states the evidence trail; facts are separated from inferences.

## Fix status (updated after remediation pass)

| Finding | Status |
|---|---|
| P0 Flaky GOA test / leaky bus isolation | **FIXED, VERIFIED** |
| P1 CI gap (9/35 crates, no clippy) | **FIXED, VERIFIED locally** (push-run pending) |
| P1 TODO.md live regressions | RESOLVED (all three were stale TODO entries): wallpaper + audio
  visibility fixed in a59e335, verified live 2026-12-03; VPN live-verified both transition
  directions on the shipped plugin (kiwi up/down); audio silent-empty path + wpctl live monitor
  fixed 2026-12-03 (`pw-dump --monitor` trigger, no polling). Split docs:
  `docs/todo/live-regression-{wallpaper-toggle,audio-pipewire,vpn-wireguard-toggle}.md` |
| P2.1 Hardcoded daemon admission list | **FIXED, VERIFIED** — manifest-driven `exclusive_actions` (option A, owner-approved); daemon list deleted; tier2 test exercises the real discovery→cache→admission chain |
| P2.2 Dual UI paradigm (VDOM) | **FIXED, VERIFIED** — framework deleted; A/B pixel diff 0 differing px |
| P2.3 Non-atomic config writes | **FIXED, VERIFIED** |
| P2.4 CLI text parsing as state source | FIXED, VERIFIED — audio: native PipeWire backend (pipewire-rs) replaces pactl/wpctl parsing and is now the default on PipeWire systems; parity enforced by the backend A/B harness (`live_backend_ab_and_action_parity`). CLI parsers remain as fallbacks (owner decision D1). Other plugins still parse CLI text where no native API work was done. |
| P2.5 Unmerged fix branches | OPEN — owner decision per branch |
| P2.6 Plugin bin-file structure | **FIXED** — the four >1,000-line bins (systemd 2,737, networkmanager 1,925, audio 1,727, awww 1,102) are now thin 5-line entrypoints over `src/` modules |
| P3 declared/minor debt | OPEN (documented; not scheduled) |

Verification evidence for fixed items: `cargo test --locked --workspace` → 1425 passed, 0 failed
(30 ignored are documented GTK-main-thread tests); `cargo clippy --locked --workspace
--all-targets -- -D warnings` → clean; the previously flaky GOA test passed 15/15 isolated runs
(10 + 5 after final state).

## P0 — Broken validation gate: flaky GOA lifecycle test with leaky bus isolation

**Symptom.** `cargo test --workspace` is intermittently red on this machine.
`plugins/gnome-online-accounts/tests/lifecycle.rs::late_owner_and_owner_restart_resnapshot_without_restarting_waft`
failed 5 of 6 isolated runs (8 s `until(...)` convergence timeout at the *first* wait), while
passing when run with sibling tests or with `RUST_LOG=debug`.

**Root cause (verified by instrumentation).** The fixture (`Bus::start()`) spawns a private
`dbus-daemon --session` on a private socket. The file header claims "isolated Unix buses; no
environment mutation", but a default session bus inherits `<standard_session_servicedirs/>`, and
this machine has `/usr/share/dbus-1/services/org.gnome.OnlineAccounts.service`. The plugin's
recovery path (`src/lifecycle.rs::establish()`) calls `StartServiceByName`, which
**D-Bus-activates the real `/usr/lib/goa-daemon` onto the test bus**. Instrumented evidence on
every failing run:

```
DIAG-LC: lookup err NameHasNoOwner: 'org.gnome.OnlineAccounts'
DIAG-LC: post-start lookup ok :1.1
DIAG: until timed out (accounts never == Unavailable)
```

The plugin reaches `Ready` with real desktop account data, skipping the asserted
`Unavailable` state. Outcome is decided by whether real-daemon activation wins the race against
the test's retry timing — hence the heisenbug.

**Impact.**

- Documented validation gate is untrustworthy:
  `docs/async-action-lifecycle-hardening-progress.md` claims `cargo test --workspace` green;
  on the author's own machine it is flaky-to-red.
- Fixture assertions can be evaluated against real user account state, not the fixture.
- Every focused dev iteration (`cargo test -p waft-plugin-gnome-online-accounts --test lifecycle
  late_owner`) fails ~80 % of the time.

**Fix direction.** Configure the private bus with a config file that omits standard service dirs
(or stub the activation name) instead of bare `dbus-daemon --session`.

## P1 — CI tests 9 of 35 crates; no clippy gate (enabler of the P0)

**Fact.** `.github/workflows/ci.yml` runs `cargo test` only on:
`waft-protocol`, `waft-config`, `waft-plugin`, `waft-plugin-power`, `waft-overview`,
`waft-settings`, `waft-launcher`, `waft --lib`, plus 4 integration suites (`tier1_entity_routing`,
`tier2_action_routing`, `tier2_multi_subscriber`, `tier3_protocol_hardening`).

The workspace has 35 crates. **Not covered in CI:** every plugin crate except power
(networkmanager, notifications, bluez, audio, eds, gnome-online-accounts, niri, systemd,
brightness, providers, and 12 more), plus `waft-ui-gtk`, `waft-client`, `waft-i18n`, `waft-core`,
`waft-ipc`, `waft-test-harness`. There is also **no clippy or fmt job in any workflow**
(grepped `.github/workflows/`: no matches).

**Consequences.**

- The P0 flake survives precisely because `waft-plugin-gnome-online-accounts` never runs in CI.
- Plugin crates carry the project's most D-Bus-sensitive logic (signal monitors, action
  cancellation, snapshot reconciliation) and are exactly the code with no CI signal.
- `docs/async-action-lifecycle-hardening-progress.md` documents clippy `-D warnings` as a local
  manual step (via `tools/run-gtk-tests-with-layer-shell-stub.sh`); nothing enforces it on push.

**Fix direction.** `cargo test --workspace --locked` (with the layer-shell stub if needed), a
clippy `-D warnings` job, and only then keep narrower jobs for speed.

## P1 — Acknowledged live regressions (user-facing)

From `TODO.md` ("Live regression triage"):

1. Overview missing wallpaper toggle despite wallpaper-manager support being wired in.
2. Missing audio sliders/controls on PipeWire-only setups where `pactl` is unusable.
   `plugins/audio/src/pactl.rs` is 1,470 lines of CLI text-output parsing; `wpctl` fallback exists
   (`src/wpctl.rs`) but the gap is acknowledged as live.
3. VPN toggle state can render active WireGuard connections as disabled.

## P2 — Systemic design debt

1. **Hardcoded action admission list in the daemon** (`crates/waft/src/daemon.rs::action_admission_key`).
   The central daemon hardcodes knowledge of specific plugin action strings (`connect`, `toggle`,
   `pair-device`, `set-profile`, …). Any new transition action in any plugin silently gets no
   admission control (duplicate-suppression) until someone edits the daemon. Violates the project's
   own design principle "NEVER do exceptional programming. ALWAYS select the systemic approach".
   The metadata for this should come from the plugin manifest (`provides --describe`) or the static
   protocol registry, not a literal list in the router.
2. **Two coexisting UI paradigms.** The homegrown VDOM (`crates/waft-ui-gtk/src/vdom/`, own
   reconciler, 1,203 lines) was referenced from ~38 files (overview widgets/toggles, launcher
   rows), while settings migrates to GTK XML templates + manual reconciliation.
   **RESOLVED (vdom-removal-plan):** all consumers converted to dumb widgets
   (`*Props`/`*Output`/`connect_output`), framework (3,439 lines incl. 1,135 test lines)
   deleted; A/B pixel diff vs the pre-conversion tree: 0/813,800 differing pixels under
   the real session theme; also caught and fixed two conversion bugs (missing badge text,
   missing explicit expand flags) plus a stage-3 update() no-op regression.
3. **KDL config writes are non-atomic** (`crates/settings/src/kdl_config.rs::save`). The writer
   validates by re-parsing and creates a `.kdl.bak` backup (good), but then writes directly with
   `std::fs::write` to the live niri config. A crash mid-write truncates the user's live
   compositor config; recovery depends on the user noticing and restoring `.bak`. Fix direction:
   write temp file + `rename` (atomic on same filesystem).
4. **CLI text-output parsing as state source.** `pactl.rs` (1,470 lines), `wpctl` status parsing,
   `brightnessctl`/`ddcutil`, `awww`/`swww` CLI parsing. Fragile against locale/format drift;
   TODO already records the pactl-on-PipeWire failure. Native APIs exist for most of these
   (WirePlumber, UPower backlight, wlr-gamma protocols).
5. **Unmerged fix branches sitting in the repo.** Verified with `git rev-list --count HEAD..<branch>`:
   - `fix/settings-audio-virtual-refresh` (4 commits, Jun 2026): refresh audio page on reopen +
     plugin-side duplicate-refresh suppression. Partly superseded — HEAD now reconciles persisted
     virtual devices at startup (`plugins/audio/bin/waft-audio-daemon.rs::reconcile_virtual_devices`)
     — but HEAD has no `refresh-status` path in `crates/settings/src/pages/audio.rs` at all, so the
     reopen-refresh half is plausibly still missing (unverified behaviorally).
   - `fix/wifi-menu-consistency` (2 commits, Mar 2026): unified `WifiNetworkRow` for overview menus.
   - `feature/claude-usage-plugin` (9 commits, Feb 2026): an entire plugin never merged, 542 behind.
   - `docs/plugin-sdk-claim-semantics` (1 commit, Mar 2026).
   Stale unmerged fixes = either lost work or misleading history. Rebasing (or deleting with a
   recorded decision) each would settle it.
6. **Plugin structure inconsistency.** Several plugins put thousands of lines in `bin/` single
   files (`plugins/systemd/bin/waft-systemd-daemon.rs` 2,736 lines;
   `plugins/networkmanager/bin/waft-networkmanager-daemon.rs` 1,898 lines) while others have
   proper `src/lib.rs` modules. Makes testing/review uneven.

## P3 — Known declared debt & minor findings

Status after the P3 processing pass (2026-12-04):

- DONE: `vrr_supported`/`vrr_enabled` renamed to `vrr_support`/`vrr` across protocol,
  niri plugin, and settings (wire keys updated in-repo; niri outputs fixture updated).
- DONE: boolean naming violations fixed — `is_day` → `day` (weather; Open-Meteo wire
  key untouched), `is_focused` → `focused` and `is_preferred` → `preferred` (niri;
  serde renames keep niri's wire keys), `is_default` → `default` (audio pactl).
- DONE: icon parsing from bytes implemented (`gdk::Texture::from_bytes`).
- DONE: `waft-ipc` removed — absorbed into overview `src/ipc/` (its only consumer).
  REMAINS: parts of `waft-core` (`Callback`, `DbusHandle`) are still in active use
  across crates; full removal is a separate refactor, still declared.
- REMAINS (declared limitations): notifications persistence in-memory only; no
  `.desktop` icon resolution (explicit non-goal).
- REMAINS (declared): plugin auto-discovery cwd-relative `./target/{debug,release}`
  fallback; relies on `XDG_RUNTIME_DIR` permissions for the daemon socket.
- REMAINS (accepted): `gtk4-layer-shell` CSS/main-thread tests stay `#[ignore]`d and
  manual — CI now runs the full workspace suite, which does not include ignored tests.

## Verified-clean areas (so the priorities above are honest)

- **No production-path panics found.** Workspace-wide scan: nearly all `unwrap()`/`expect()` hits
  are inside `#[cfg(test)]` modules; the handful in production code are justified invariants
  (`daemon.rs:321,335` "validated above"; `niri/config.rs` "just created" after insertion).
- **Notifications D-Bus ingress/server** has no panic paths on malformed input.
- **Providers plugin** explicitly avoids logging tokens; credential-source fallback documented.
- **Daemon core** (`crates/waft/src/daemon.rs`): backpressure eviction of stalled subscribers,
  priority control delivery, crash circuit-breaker, cache eviction on disconnect — all present
  and tested.
- **i18n** locale files are consistent (en-US + cs-CZ pairs across all localized plugins).
- **TODO/FIXME/HACK count** in non-test Rust: 1 (the icon stub above).
