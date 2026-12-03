# Plan: Remove the VDOM from `waft-ui-gtk` and `waft-overview`

## Status

**COMPLETE.** All seven stages executed; framework deleted; A/B pixel-verified under the
real session theme. Remaining optional follow-ups live in the findings doc backlog.

## Goal

Retire the homegrown virtual DOM (`crates/waft-ui-gtk/src/vdom/`, 3,457 lines) and converge
the widget crate and `waft-overview` on the established dumb-widget pattern
(`*Props` / `*Output` / `connect_output()`), the architecture already documented in
`AGENTS.md` and proven by the settings XML migration.

This is a UI-internal migration. It must not change DBus ownership, daemon protocol
behavior, plugin behavior, threading boundaries, or any public protocol/API outside the
widget crate's internal composition style.

## Key insight driving the approach

The `vdom::Component` trait (`build` / `update` / `widget` / `connect_output`) **is** the
dumb-widget contract. The overhead is everything around it: `VNode` builders,
`RenderFn`/`RenderComponent`, and the reconciler. Therefore each migration step converts a
widget's internals from declarative render to stored GTK widget refs with a manual
`update(props)` diff — while keeping the same public type name, props, output type, and
(when later-stage consumers still need it) a manual `impl Component`. Consumers remain
untouched at each step; the `Component` trait itself is retired in the final stage once no
consumer uses VNode machinery.

## Non-goals

- No visual changes: CSS class names, spacing constants, icon fallbacks, ellipsize,
  alignment, and signal wiring must be preserved exactly (they are the observable
  contract).
- No dynamic-list algorithm changes: keyed behavior comes from the proven
  `entity_keyed_base` / `keyed_widget_list` patterns, not a new mechanism.
- No new dependencies.

## Inventory (37 consumers, 3,457 framework lines)

Framework to delete in the final stage:

| File | LOC |
|---|---|
| `crates/waft-ui-gtk/src/vdom/reconciler.rs` | 1,203 |
| `crates/waft-ui-gtk/src/vdom/tests.rs` | 1,135 |
| `crates/waft-ui-gtk/src/vdom/primitives.rs` | 622 |
| `crates/waft-ui-gtk/src/vdom/vnode.rs` | 251 |
| `crates/waft-ui-gtk/src/vdom/container.rs` | 103 |
| `crates/waft-ui-gtk/src/vdom/component.rs` | 76 |
| `crates/waft-ui-gtk/src/vdom/render_component.rs` | 45 |
| `crates/waft-ui-gtk/src/vdom/mod.rs` | 22 |

Consumers, grouped by migration stage:

| Stage | File | LOC | vdom APIs used |
|---|---|---|---|
| 1 (pilot) | `overview/ui/feature_toggles/menu_button.rs` | 76 | RenderFn, VNode, primitives |
| 1 (pilot) | `overview/ui/feature_toggles/menu_info_row.rs` | 46 | RenderFn, VNode |
| 1 (pilot) | `overview/ui/feature_toggles/menu_settings.rs` | 41 | RenderFn, with_output forwarding |
| 2 | `overview/ui/feature_toggles/bluetooth_device.rs` | 67 | RenderFn, with_output |
| 3 | `waft-ui-gtk/widgets/menu_chevron.rs` | 30 | Component |
| 3 | `waft-ui-gtk/widgets/info_card.rs` | 103 | Component/VNode |
| 3 | `waft-ui-gtk/widgets/connection_row.rs` | 82 | Component/VNode |
| 3 | `waft-ui-gtk/widgets/app_result_row.rs` | 80 | Component/VNode |
| 3 | `waft-ui-gtk/widgets/toggle_button.rs` | 111 | Component/VNode |
| 3 | `waft-ui-gtk/widgets/slider.rs` | 108 | Component/VNode |
| 3 | `waft-ui-gtk/widgets/drop_zone.rs` | 115 | Component/VNode |
| 4 | `waft-ui-gtk/widgets/countdown_bar.rs` | 314 | Component/VNode/VProgressBar |
| 4 | `waft-ui-gtk/widgets/status_cycle_button.rs` | 248 | Component/VNode |
| 4 | `waft-ui-gtk/widgets/search_result_list.rs` | 55 | keyed list over Components |
| 4 | `waft-ui-gtk/widgets/search_pane.rs` | 352 | Component composition |
| 4 | `waft-ui-gtk/widgets/feature_toggle.rs` | 319 | Component/VNode |
| 4 | `waft-ui-gtk/audio/device_row.rs` | 88 | Component/VNode |
| 4 | `waft-ui-gtk/audio/slider_menu.rs` | 97 | Component/VNode |
| 4 | `waft-ui-gtk/bluetooth/device_row.rs` | 105 | Component/VNode |
| 4 | `waft-ui-gtk/backup/method_row.rs` | 61 | Component/VNode |
| 4 | — | — | move `VProgressBar` out of `vdom/` into `widgets/progress_bar.rs` |
| 5 | `overview/ui/agenda/attendee_row.rs` | 49 | RenderFn |
| 5 | `overview/ui/agenda/attendee_list.rs` | 47 | keyed list |
| 5 | `overview/ui/agenda/agenda_details.rs` | 94 | Component/VNode |
| 5 | `overview/ui/calendar/day_cell.rs` | 84 | Component/VNode |
| 6 | `overview/components/toggles/settings_app_tracker.rs` | 167 | menu row composition |
| 6 | `overview/components/toggles/backup.rs` | 189 | Component/VNode |
| 6 | `overview/components/toggles/network/mod.rs` | 110 | Component/VNode |
| 6 | `overview/components/toggles/network/tethering.rs` | 279 | Component/VNode |
| 6 | `overview/components/toggles/bluetooth.rs` | 350 | Component/VNode |
| 6 | `overview/components/toggles/network/wired.rs` | 467 | Component/VNode |
| 6 | `overview/components/toggles/network/wifi.rs` | 453 | Component/VNode |
| 6 | `overview/components/toggles/network/vpn.rs` | 540 | Component/VNode |
| 6 | `overview/components/brightness_sliders.rs` | 321 | Component/VNode |
| 6 | `overview/components/notification_group.rs` | 352 | Component/VNode |
| 6 | `overview/components/audio_sliders.rs` | 698 | keyed list |
| 6 | `overview/ui/agenda/agenda_card.rs` | 238 | Component/VNode |
| 6 | `overview/ui/calendar/month_grid.rs` | 237 | Component/VNode |
| 7 | — | — | delete `vdom/`, retire `Component` trait, final sweep |

## Stages

### Stage 1 — Pilot: feature-toggle menu rows (overview) — DONE

**Scope:** `menu_button.rs`, `menu_info_row.rs`, `menu_settings.rs` (~163 lines). The
smallest overview-visible surface that exercises all three migration shapes:

- a static label-value row (`menu_info_row`) — build once, update texts,
- a leaf button with output events (`menu_button`) — stored widget refs, manual diff,
- output forwarding (`menu_settings`) — wraps `menu_button`, forwards its output.

**Preserved API (consumers untouched):** `FeatureToggleMenuButton*` /
`FeatureToggleMenuInfoRow*` / `FeatureToggleMenuSettingsButton*` type names, `Props`
structs, `Output` enums, `::build(&props)`, `.update(&props)`, `.widget()`,
`connect_output()`. The pilot files keep a manual `impl Component` because
`bluetooth_device.rs` (Stage 2) still calls `VNode::with_output::<FeatureToggleMenuButton>`;
that impl is deleted in Stage 2.

**Exit criteria:** no `VNode`/`RenderFn` usage in the three pilot files (the single
`vdom::Component` import per file is the retained adapter trait, removed in Stage 2); all
consumers compile unchanged; workspace tests pass; clippy `-D warnings` clean; visual smoke
check of a feature-toggle menu (spacing, `flat`/`device-row`/`menu-row` CSS classes,
spinner, icons). Callback fields use the canonical `waft_core::Callback<T>` type.

**Result:** implemented. All three files build once and diff in place; consumers
(`menu.rs`, `bluetooth.rs`, `wired.rs`, `wifi.rs`, `settings_app_tracker.rs`) untouched;
workspace tests green, clippy clean. **Stage 2 superseded the retained adapter:** the
`impl Component` blocks are gone; the widgets now expose inherent
`build`/`update`/`widget`/`connect_output` methods (same signatures), and the four
consumer files dropped their `use waft_ui_gtk::vdom::Component;`. `menu_info_row` lost its
unused `update`/stored labels (consumers only ever build info rows; documented here as a
small deliberate API shrink). Broadway screenshot after conversion is byte-identical to
the Stage 1 baseline (same PNG size, same layout).

**Visual verification (broadway):** the pilot was rendered headlessly and screenshotted
(`target/visual-smoke/feature_toggle_menu_rows.png`, viewed and checked): Bluetooth row
with primary+secondary icons and switch ON; disabled Wi-Fi row dimmed with spinner and
switch OFF; hidden row absent; info row with `dim-label` left / right-aligned value;
settings button with `preferences-system-symbolic` icon. The repeatable harness is
`crates/overview/src/ui/feature_toggles/visual_smoke.rs` (gated behind `WAFT_VISUAL_SMOKE=1`):

```sh
XDG_RUNTIME_DIR=target/visual-smoke/xdg gtk4-broadwayd :5 &   # GTK4 server; NOT gtk3's broadwayd
GDK_BACKEND=broadway BROADWAY_DISPLAY=:5 WAFT_VISUAL_SMOKE=1 \
    cargo test -p waft-overview visual_smoke -- --nocapture
```

Capture notes: `WidgetPaintable` + `gtk::Snapshot` -> `gsk` texture -> PNG works reliably
only before the surface's first frame callback, so the harness snapshots after non-blocking
main-context iterations; animated frames are best-effort. Reuse this harness pattern for
every subsequent stage's smoke check.

### Stage 2 — Finish the feature-toggle menu — DONE

`bluetooth_device.rs` converted from `RenderFn`/`VNode::with_output` to a dumb widget
wrapping `FeatureToggleMenuButton` (props mapping + output remap `Click` →
`ToggleConnect`, same `BluetoothDeviceRow*` public names). The manual `Component` impl on
`FeatureToggleMenuButton` was removed; `menu.rs` needed no changes (already vdom-free).
After this stage the entire `ui/feature_toggles/` directory is vdom-free; overview's
remaining vdom consumers are the Stage 5/6 files (13 files).

### Stage 3 — waft-ui-gtk leaf widgets — DONE

All seven leaf widgets converted to dumb widgets with stored GTK refs and inherent
`build`/`update`/`widget`/`connect_output` methods:
`menu_chevron`, `connection_row`, `app_result_row`, `info_card`, `toggle_button`,
`drop_zone`, `slider` (the scale's interaction model — pointer-down suppression,
gesture/scroll tracking, commit debounce — replicated 1:1 from the reconciler entry).

`menu_chevron`, `app_result_row`, and `slider` keep thin `Component` shims only because
`feature_toggle.rs` (stage 4), `search_result_list.rs` (stage 4), and `slider_menu.rs`
(stage 4) still compose them through `VNode::new`/`VNode::with_output`; the shims die in
stage 4. Consumers calling the now-inherent methods dropped their unused
`vdom::Component` imports (`brightness_sliders`, `notification_group`, `network/{mod,vpn,
tethering}`). `VScale` was private to slider and embedded there; no new public widgets.

Verified: workspace tests green, clippy `-D warnings` clean, and a new broadway capture
(`stage3_widgets.png`) showing connection rows (active/transitioning), info card (update
via `set_title`), slider at 65% with collapsed expand chevron, toggle button, and both
chevron rotations.

### Stage 4 — waft-ui-gtk composed widgets + rows — DONE

All converted to dumb widgets with stored GTK refs and inherent methods:
`countdown_bar` (timer logic unchanged; visual is the new `widgets/progress_bar.rs` —
`VProgressBar` semantics rescued out of `vdom/`), `status_cycle_button`, `feature_toggle`,
`search_result_list` (positional rows updated in place, tail add/remove — the vdom keys
were `item-{index}`), `search_pane` (already gtk-composed; vdom import dropped),
`audio/device_row`, `audio/slider_menu` (URN-keyed device rows: in-place update, remove
absent, order follows props via `insert_child_after`), `bluetooth/device_row`,
`backup/method_row`. The `Component` shims on `menu_chevron`, `app_result_row`, and
`slider` are deleted — their last vdom consumers converted here. `waft-ui-gtk` now has
ZERO vdom code references outside `vdom/` itself; the module stays only for overview's
stage 5/6 consumers.

Regression repaired from stage 3: `app_result_row`'s shim had made `update()` a no-op,
but the reconciler previously updated row content when search results changed; it now has
a real `update()` (badge/icon/name/subtitle refs, subtitle visibility instead of alternate
tree shapes — visually identical).

Verified: workspace tests green, clippy `-D warnings` clean, broadway capture
(`stage4_widgets.png`) shows feature toggle (active + details + collapsed chevron), audio
slider menu at 42% with collapsed device list, search list with row 1 selected, cycle
button, bluetooth/backup/audio rows, countdown bar.

### Stage 4 A/B pixel-diff verification — DONE

Before proceeding further, all 19 converted widgets were verified against the original
vdom renders by A/B pixel diffing: the identical capture harness
(`crates/overview/src/ui/feature_toggles/ab_capture.rs`, 24 widgets/states) ran in a
temporary worktree at the pre-conversion commit (`9c632ff`, vdom widgets) and in the
current tree (dumb widgets), both under `gtk4-broadwayd`. Determinism rules: state via
build props only (no post-build revealer/chevron changes), countdown never started,
frozen-clock snapshot path. Same gtk4 0.11.3/libadwaita 0.9.1 in both trees.

**Result: 0/650,520 differing pixels; old capture, new capture, and a re-run share one
MD5 (`322b9cb6…`) — byte-identical PNG files.**

The diff caught two real conversion bugs, both fixed:

1. `app_result_row` never set the badge text (empty label vs "A"/"W"/">"), shifting
   every search row left by the badge width. Fixed; plus the no-subtitle/subtitle tree
   shapes are now replicated exactly (name directly in the row vs a text column), with
   `update()` reparenting the name across that boundary — a wrap-label width-negotiation
   difference inside the extra column caused a ~2px glyph shift otherwise.
2. `menu_info_row` lost the reconciler's explicit expand flags. The reconciler sets
   `hexpand=false`/`vexpand=false` on every box, button, and label (builder defaults);
   explicit false blocks GTK's expansion propagation, so the value label's
   `hexpand(true)` stopped at `value_box` and the value sat right after the label.
   Without the flags it propagated to the row and the value jumped to the far edge.

Systemic fix applied to all converted widgets: explicit `hexpand`/`vexpand` flags now
replicate the old builder values (false unless the old render chained `.hexpand(true)`),
so expansion semantics match in any parent context, not just the harness column.

Reruns are gated: `WAFT_AB_CAPTURE=1` for capture; the old tree can be recreated with
`git worktree add <path> 9c632ff` + copying `ab_capture.rs` (one-line `mod` registration).

**Theme validity of the result:** the captures were rendered under the user's real theme,
not a synthetic one. The capture processes inherit the live session bus, so libadwaita's
appearance portal answered with the session's actual `color-scheme=prefer-dark` and
`accent-color=red`; the PNGs carry that palette (accent ≈ RGB(230,40,60) on switches/
sliders, dark cards ≈ RGB(45,45,58)). Since style rendering is a pure function of
(widget tree, CSS classes, theme CSS), and the trees are pixel-proven identical with
verbatim class lists and unchanged app CSS (`main_window.rs` has no diff since `9c632ff`
and contains no structural selectors), any theme renders both trees identically. The
only theoretical exception — third-party themes using structural selectors — does not
apply: libadwaita apps ignore `gtk-theme-name` (session uses Adwaita-dark + portal
accent), and the app CSS has no such selectors. If a custom theme is ever forced via
`GTK_THEME` on adw apps, rerun the A/B harness with the same variable to re-verify.

### Stage 5 — overview leaf rows — DONE

`agenda/attendee_row`, `agenda/attendee_list`, `agenda/agenda_details`, and
`calendar/day_cell` converted to static dumb widgets (consumers rebuild them fresh and
never call `update`, so none was added). Conditional sections in agenda details keep the
old build-time child structure; day-cell CSS classes use full-list replacement;
expand flags replicate the reconciler's explicit defaults. Consumer files
(`agenda_card.rs`, `month_grid.rs`) dropped their unused `vdom::Component` imports.

**A/B re-verified against `9c632ff` with the extended harness (28 widgets/states,
including agenda details with location/attendees/HTML description and four day-cell
states): 0/813,800 differing pixels; both captures share MD5 `ef00471f…`.**

### Stage 6 — overview toggles and keyed lists — COMPLETE BY SUBSUMPTION

Every file in this stage's list (`settings_app_tracker`, `backup`, `network/{mod,tethering,
bluetooth,wired,wifi,vpn}`, `brightness_sliders`, `notification_group`, `audio_sliders`,
`agenda_card`, `month_grid`) had only one vdom dependency: the `vdom::Component` import
needed to call `::build`/`.update` on widgets that Stages 1–5 made inherent. Those imports
were removed as part of the earlier stages (forced by clippy), and a full sweep confirms
no `RenderFn`/`RenderComponent`/`with_output`/`VNode` usage remains anywhere in overview.
Keyed list behavior now lives in the converted widgets themselves (`search_result_list`,
`audio/slider_menu`, `app_result_row`). No user-visible code changes were required in
this stage.

### Stage 7 — Delete the framework — DONE

- Deleted `crates/waft-ui-gtk/src/vdom/` (3,439 lines: reconciler 1,203, tests 1,135,
  primitives 622, vnode 251, container 103, component 76, render_component 45, mod 22)
  and the `pub mod vdom` declaration.
- `ab_capture.rs` no longer imports `vdom::Component`; old-tree copies get the import
  patched in during the copy step (documented in the harness header).
- Final sweep: `rg vdom crates/ plugins/` matches only provenance comments in doc headers.
- Test count 1,429 → 1,428 (the framework's 3 test functions deleted; net count still
  above the pre-migration 1,427 thanks to the smoke + A/B harnesses and per-widget tests).
- Workspace tests green, clippy `-D warnings` clean, visual smoke re-run post-deletion
  (all three captures saved).
- Findings doc P2.2 marked FIXED, VERIFIED.

## Per-stage exit criteria (all stages)

- `cargo test --workspace --locked` green (test count must not drop by more than the
  framework's own test lines deleted in Stage 7).
- `cargo clippy --locked --workspace --all-targets -- -D warnings` clean.
- No new `gtk::Image` usages — icons go through `IconWidget` (AGENTS.md convention).
- No polling added; updates stay event/subscription-driven.
- Public type names, props, outputs, and CSS classes unchanged — grep diffs show no
  consumer-signature changes except where a stage explicitly includes them.

## Risks and mitigations

| Risk | Mitigation |
|---|---|
| List reordering/keying regressions (the historic VDOM bug class) | Use the proven keyed-list patterns from settings; per-toggle smoke checks in Stage 6 |
| Signal handler leaks on rebuild | Dumb widgets update in place and never rebuild; `connect_output` called once, matching the documented lifecycle patterns (`docs/widget-lifecycle-patterns.md`) |
| CSS/visual drift | Structure, spacing, and class names replicated verbatim; Stage 1 pilot is the visual reference |
| Animation behavior loss (countdown_bar, revealer-style transitions) | Preserve hidden-flag / deferred-removal patterns from `docs/widget-lifecycle-patterns.md` |
| Coverage loss when the 1,135-line vdom test suite dies | Per-widget behavior tests added alongside each conversion; total non-framework test count must grow |

## Verification

Per stage: workspace tests + clippy (above) plus `tools/run-gtk-tests-with-layer-shell-stub.sh`
where GTK main thread is involved. Final stage adds the full sweep and a manual overview
smoke pass (toggle grid, network toggles, agenda, calendar, audio sliders, launcher rows).
