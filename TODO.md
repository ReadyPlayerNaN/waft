# Notification toast bubbles

Think of having the toasts as unobtrusive bubbles

# Meeting invite

Whenever an email with meeting invite is received, present it as calendar notification. Provide actions to accept, decline, maybe and open calendar.

# SNI tray

Consider having the SNI tray in the waft overview.
(Status Notifier Items)

# Feature toggle feedback

The feature toggles do give feedback in case of failure

# Live regression triage

Each regression is tracked in its own doc with facts, hypotheses, diagnostics, and fix direction:

- Wallpaper toggle missing in overview — **RESOLVED** (fixed in a59e335; entry was stale):
  [docs/todo/live-regression-wallpaper-toggle.md](docs/todo/live-regression-wallpaper-toggle.md)
- Audio sliders on PipeWire-only setups — **RESOLVED + LIVE MONITORING ADDED 2026-12-03**:
  visibility fixed in a59e335 (stale entry); silent-empty pactl path now logged with wpctl
  auto-fallback; wpctl backend now live via a `pw-dump --monitor` trigger stream
  (event-driven, no polling):
  [docs/todo/live-regression-audio-pipewire.md](docs/todo/live-regression-audio-pipewire.md)
- VPN toggle for active WireGuard — **RESOLVED, LIVE-VERIFIED 2026-12-03**: connect and
  disconnect transitions tracked correctly on the shipped plugin (kiwi up → Connected,
  down → Disconnected in ~1 s); 2026-12-03 hardening for residual edge cases in this
  worktree:
  [docs/todo/live-regression-vpn-wireguard-toggle.md](docs/todo/live-regression-vpn-wireguard-toggle.md)

---

# `waft-settings` Wireless

* Provide ability to configure per-network wifi settings from waft-settings
* Provide ability to share network via qr code
* Provide ability to forget a known network

# `waft-settings` online accounts

* Provide ability to add a new online account from within waft-settings

# `waft-settings` audio

* Provide ability to create virtual audio devices

# `waft-settings` brightness updates

Changing the brightness externally must update the value in waft, currently I am changing brightness via `swayosd-client` and waft does not see the value change

# `waft-settings` brightness updates

I have brightness controls for "Built-in Display" and diplay controls for "California Institute of Technology 0x1413". These are the same displays and should manifest as same UI in the waft-settings - the brightness controls should be in the same "device box" as the other settings like resolution
