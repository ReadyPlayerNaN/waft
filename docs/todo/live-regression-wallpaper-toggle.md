# Live regression: wallpaper toggle missing in waft-overview

Split from the combined "Live regression triage" entry in `TODO.md`.

## Resolution: RESOLVED (stale TODO entry)

The regression was fixed on 2026-08-06 in `a59e335` ("Fix overview wallpaper, audio, and VPN
live state"), which added `entity::display::WALLPAPER_MANAGER_ENTITY_TYPE` to the overview's
`ENTITY_TYPES` subscription list (`crates/overview/src/app.rs:31`). The original bug was exactly
the missing subscription: the daemon held the entities, but the overview never asked for them.

The triage entry stayed in `TODO.md` after the fix and read as live for four months.

**Live verification (2026-12-03, daemon + `waft-awww-daemon` from `/usr/bin` running):**

- `waft query wallpaper-manager` returns `awww/wallpaper-manager/all` (`active: true`,
  `available: true`, mode StyleTracking) plus the per-output entity — the daemon side is
  healthy and would be delivered to any subscriber.
- Subscription (`app.rs:31`), toggle component, and `<WallpaperToggle />` layout entry are all
  present; the running overview binary post-dates the fix.

## Original analysis (retained for the record)

The wiring itself is complete and correct:

- Toggle component exists: `crates/overview/src/components/toggles/wallpaper.rs` —
  subscribes to the `wallpaper-manager` entity type, expects the aggregate URN
  `awww/wallpaper-manager/all`, dispatches `start`/`stop` on click.
- Layout declares it: `<WallpaperToggle />` in `crates/overview/src/layout/default.xml`;
  `crates/overview/src/layout/renderer.rs` has the `"WallpaperToggle"` instantiation arm.
- Plugin publishes the entity: `plugins/awww/bin/waft-awww-daemon.rs::get_entities`
  pushes per-output URNs (`awww/wallpaper-manager/{output}`) **and** the
  `awww/wallpaper-manager/all` aggregate unconditionally.

The gating that decides visibility:

- `crates/overview/src/ui/feature_toggles/simple_toggle.rs` (~lines 128–150): the toggle
  is only "available" (rendered by the grid rebuild) when the entity store holds
  **at least one** `wallpaper-manager` entity. When the store is empty the toggle is
  silently omitted — no error, no placeholder, no log surfaced to the user.
- Note: `entities.first()` picks an arbitrary entity of the type (HashMap order), so the
  rendered state may come from either the `all` aggregate or a per-output entity — both
  deserialize to `WallpaperManager`, but this is fragile and worth hardening while in
  the area.

## Hypotheses (superseded by live verification)

1. ~~**Plugin publishes nothing at runtime** (leading).~~ **Disproved** — the live query
   shows both entities published and cached.
2. ~~Config-dependent publish behavior~~ — moot; entities are published regardless.

The surviving, genuinely useful observation from this investigation is systemic: when a
subscribed entity type has no entities, `simple_toggle.rs` hides the toggle **silently**. If
the subscription had still been missing, nothing anywhere would have said so. The
"subscribe-list completeness" failure class is now covered by the regression docs' shared
recommendation: surface "plugin Running but zero entities for a subscribed type" in the UI
or logs.
