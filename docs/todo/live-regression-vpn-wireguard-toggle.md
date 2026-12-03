# Live regression: VPN toggle renders active WireGuard connections as disabled

Split from the combined "Live regression triage" entry in `TODO.md`.

## Resolution: hardening fixes IMPLEMENTED 2026-12-03; transition path needs one live check

The original regression was addressed on 2026-08-06 in `a59e335` (wireguard type handling
in `is_vpn_type`, ActiveConnection `Other(1..=4)` state mapping) and refined by later VPN
commits. The triage entry was never removed from `TODO.md`.

**Live verification (2026-12-03):** `waft query vpn` vs `nmcli -f TYPE,STATE,ACTIVE c s`
agree exactly for the three WireGuard profiles on this machine (all correctly
`Disconnected` while inactive). No WireGuard connection was activated, so the
connect-transition path could not be observed live.

**Implemented this pass (fixes for the residual silent-failure paths found in review):**

1. **`plugins/networkmanager/src/signal_monitor.rs`**
   - Subscribed to `org.freedesktop.NetworkManager.Connection.Active.StateChanged`. WireGuard
     actives have no `VPN.Connection` interface and their `PropertiesChanged` frames can lack
     `Type`; the signal guarantees an authoritative VPN refresh on every transition.
   - The `PropertiesChanged` `State` handler no longer silently skips when the `Type` read
     fails or returns empty — an unreadable type now triggers the refresh (a spurious refresh
     is a cheap authoritative re-read; a skipped one strands an active connection as
     Disconnected).
2. **`plugins/networkmanager/bin/waft-networkmanager-daemon.rs`** — the initial active-VPN
   read no longer does `unwrap_or_default()`: it retries three times with backoff and logs
   loudly before falling back, so a startup read failure is visible instead of publishing
   every profile as Disconnected.
3. **`plugins/networkmanager/src/vpn.rs`** — active-state read refactored onto an injectable
   connection (`get_active_vpn_connections_on`) and covered by
   `vpn_refresh_tests.rs::active_wireguard_without_vpn_connection_interface_reports_connected`,
   a hermetic-bus regression test serving a fake NM with a WireGuard ActiveConnection
   (`Type = wireguard`, `State = 2`, no `VPN.Connection` interface) asserting `Connected`.

All plugin tests pass; clippy `-D warnings` clean.

**Live transition test (2026-12-03, performed against the running installed plugin
`/usr/bin/waft-networkmanager-daemon`, after owner approval):**

1. `nmcli c up kiwi` (WireGuard): activated in ~270 ms.
2. `waft query vpn`: `networkmanager/vpn/kiwi` state flipped to **Connected** via the
   shipped signal path (first poll after activation; disconnect direction measured
   tightly, connect direction converged within the polling window).
3. `nmcli c down kiwi`: deactivated in ~140 ms; `waft query vpn` showed **Disconnected**
   ~1 s later — a tight, measured bound on the disconnect transition.
4. End state: `nmcli` and waft agree for all three profiles; session restored to baseline.

**Conclusion:** the WireGuard transition path works correctly on the shipped code. The
regression does not reproduce — it was fixed by `a59e335` plus the later VPN hardening
commits (`4de3699`, `907bb43`, `e7cbf08`), and the TODO entry was stale. The 2026-12-03
hardening (this worktree: `ActiveConnection.StateChanged` subscription, no silent
refresh-failure swallowing, Type-read fail-safe, bus regression test) covers the residual
edge cases the installed binary does not; it ships with the next build.

## Symptom

The VPN toggle can render active WireGuard connections as disabled (off) while the
connection is in fact up.

## Status (superseded by the resolution above)

OPEN at time of writing — the exact failing step needed runtime evidence. The candidate
paths below drove the implemented fixes; each is labeled with its disposition.

## Facts (from code reading)

**Type handling is present**: `plugins/networkmanager/src/vpn.rs::is_vpn_type`
(line 17–19) accepts both `"vpn"` and `"wireguard"`, so WireGuard active connections
are not filtered out by type.

**State mapping exists**:

- `get_active_vpn_connections` (vpn.rs, ~lines 68–141) walks NM `ActiveConnections`,
  reads `Type`/`Uuid`/`State`, prefers the `org.freedesktop.NetworkManager.VPN.Connection`
  `VpnState` property, and falls back to `VpnState::from_active_state(state_code)`
  (`plugins/networkmanager/src/state.rs` lines 14–21: NM active-connection state 2 →
  `Connected`).
- The code already carries a comment (vpn.rs lines 47–61) acknowledging that VPN
  actives often arrive as `NmDeviceState::Other(1..=4)` and maps those via
  `from_active_state` — so the WireGuard-specific mapping problem was at least partly
  addressed previously.

**Error swallowing in the refresh path**: the daemon refresh uses
`let active_vpns = get_active_vpn_connections(&conn).await.unwrap_or_default();`
(`plugins/networkmanager/bin/waft-networkmanager-daemon.rs`). Any refresh failure —
D-Bus timeout, property disappearing mid-read — yields an **empty map**, which merges
as "no active VPNs": every VPN entity renders `Disconnected`. The failure is unlogged.

**UI semantics**: `crates/overview/src/components/toggles/network/vpn.rs` computes the
consolidated toggle as any-`Connected` across `vpn` entities; `Disconnected` entities
make the toggle render off and offer `connect`.

## Hypotheses (dispositions after review + fixes)

1. **Refresh failure silently empties the active map** (the `unwrap_or_default()` path).
   CONFIRMED as a live code defect (startup path) — fixed: retries + error logging.
2. **Missed refresh trigger on WireGuard transitions.** CONFIRMED as a coverage gap —
   fixed: `Connection.Active.StateChanged` subscription; PropertiesChanged Type-read
   failure no longer drops the event.
3. **Per-profile merge mismatch**: `states` is keyed by NM connection UUID. NOT
   REPRODUCED; the read and merge paths key by UUID consistently, and the new bus
   fixture covers the UUID-keyed merge for wireguard. If the live check still shows a
   mismatch, instrument here first.

## Reproduction / diagnostics

On a machine with an active WireGuard connection:

1. `waft query vpn` — compare the plugin-published `state` per VPN entity against
   `nmcli -f GENERAL.STATE,UUID c show <wg-profile>`.
2. Enable NM plugin debug logs; reconnect WireGuard; capture whether
   `get_active_vpn_connections` runs after the ACTIVATED transition and what it
   returns.
3. Watch for the silent path: if no refresh error is logged today, temporarily log the
   `unwrap_or_default()` branch (or add `log::warn!` in `get_active_vpn_connections`'
   error return) and reconnect.
4. `nmcli c up/down` in quick succession to exercise transition races.

## Fix direction

1. **Stop swallowing refresh failures**: log the error and keep/refresh the previous
   authoritative state instead of defaulting to an empty map (consistent with
   `docs/analysis/async-action-lifecycle-plugin-audit.md` "failed requests preserve last
   known state" for providers — NM should behave the same).
2. **Authoritative re-snapshot on transitions**: verify the signal monitor re-triggers a
   full active-VPN refresh on every `ActiveConnection` state change (including
   WireGuard), and that a refresh in flight during a transition cannot leave the final
   state unapplied (this pattern was hardened elsewhere — see
   `crates/settings/src/display/action_reconciliation.rs` for the established approach).
3. **Regression test**: a snapshot/signal fixture with a WireGuard ActiveConnection
   (type `wireguard`, `State = 2`, no `VPN.Connection` interface) must produce
   `VpnState::Connected` and a published entity — asserting hypothesis 1 and 3 cannot
   regress.

## Acceptance

- Connecting WireGuard flips the VPN toggle to active within signal latency; the toggle
  never shows disabled while `nmcli` reports activated.
- Refresh failures produce a log and preserve last-known state, never a silent
  all-disconnected flip.
- New WireGuard regression test passes; workspace tests stay green.
