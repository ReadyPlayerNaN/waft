# waft-activity-daemon

Opt-in activity tracker. Records which window has focus and when (including
title changes), plus idle and lock periods, into a local SQLite database for
later processing into time reports.

**Nothing is recorded until enabled.** Enable via the Activity page in
`waft-settings` (or the `set-enabled` action).

## Entity types

| Entity type       | Purpose                                                        |
| ----------------- | -------------------------------------------------------------- |
| `activity-status` | Live tracking status: current app/title, idle, locked, daily total, settings mirror |

## How it works

Three event-driven sources feed a small state machine; every state transition
closes the previous interval and opens the next one:

- **Focus + titles** — its own `niri msg --json event-stream` connection.
  When `log_titles` is enabled, window title changes start a new segment.
- **Idle** — the `ext_idle_notify_v1` Wayland protocol. The plugin arms an
  `ext_idle_notification_v1` with the configured threshold and reacts to
  `Idled`/`Resumed` events. Note: compositors do not re-emit `Idled` for a
  seat that is already idle at registration, so the initial idle state is
  seeded from logind's `IdleHint`.
- **Lock/suspend** — logind `Lock`/`Unlock` session signals and
  `PrepareForSleep`. Locked intervals are recorded as `locked`; suspend
  closes everything and leaves a gap, wake resumes per current focus.

## Storage

SQLite database at `~/.local/state/waft/activity.db` (WAL mode):

- `intervals` — finished records: `kind` (`active`/`idle`/`locked`), `app_id`,
  `title`, `window_id`, `workspace_id`, `start_ms`, `end_ms` (wall-clock epoch
  milliseconds, local day boundaries for daily totals).
- `current` — single-row mirror of the in-progress interval, refreshed every
  30 s and closed at boot when stale (crash recovery loses at most one flush
  window).

Timesheet tools can read the DB directly while the daemon runs (WAL allows
concurrent readers). The bundled viewer additionally maintains a `note`
free-text column on `intervals` and the `tags` / `interval_tags` tables for
per-entry annotations and reusable tags; the plugin itself never reads or
writes them.

## Configuration

Settings live in `~/.config/waft/activity.toml`, owned by the plugin itself
(not `config.toml` plugin settings). They change at runtime through the
plugin actions used by the settings page and persist automatically:

```toml
enabled = false          # opt-in; nothing records while false
idle_threshold_s = 300   # seconds without input before the session counts as idle (30-3600)
log_titles = true        # store window titles and segment on title changes
retention_days = 30      # older intervals are pruned (1-3650)
work_apps = []           # app_ids whose active time counts as "work" instead of "other"
```

Setting `log_titles = false` clears the open interval's stored title and writes
`NULL` titles when intervals close or recover after a restart. This does not
rewrite earlier history or hide the current title from live status consumers.

`work_apps` entries are matched against the focused window's `app_id`
(exactly as niri reports it, e.g. `"alacritty"`). The category is decided
when an interval is closed — changing the list never rewrites history.
Edit it in Waft Settings → Activity, or via the `add-work-app` /
`remove-work-app` actions.

## Actions

| Action                | Params                        | Effect                                  |
| --------------------- | ----------------------------- | --------------------------------------- |
| `toggle`              | none                          | Flip recording on/off (overview tile)   |
| `set-enabled`         | `enabled: bool`               | Start/stop recording                    |
| `set-idle-threshold`  | `seconds: u64`                | Change idle threshold, re-arm monitor   |
| `set-log-titles`      | `log_titles: bool`            | Toggle title recording and segmentation               |
| `set-retention-days`  | `days: u64`                   | Change retention, prune immediately     |
| `add-work-app`        | `app_id: string`              | Classify an app as work                 |
| `remove-work-app`     | `app_id: string`              | Remove the work classification          |

## Requirements

- Niri compositor (`NIRI_SOCKET` set); focus tracking is the main purpose
- A Wayland compositor implementing `ext_idle_notify_v1` (niri does)
- `org.freedesktop.login1` on the system bus for lock/suspend boundaries
