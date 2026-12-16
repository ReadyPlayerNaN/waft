#!/bin/bash
# Inner: runs INSIDE the isolated D-Bus session (dbus-run-session).
# Args: REPO T RT NEWWAYLAND NEWNIRI SHOTS
set -u
REPO="$1"; T="$2"; RT="$3"; NEWWAYLAND="$4"; NEWNIRI="$5"; SHOTS="$6"
export RUST_LOG=warn
# daemon: WAFT_DAEMON_SOCKET override must make it bind $T/... even though
# XDG_RUNTIME_DIR (and therefore the default path) points at the LIVE dir —
# the pre-fix code refused to start here ("another waft daemon ...").
# XDG_STATE_HOME keeps the notifications panel off the live SQLite store.
XDG_RUNTIME_DIR="$RT" \
XDG_STATE_HOME="$T/state" \
WAYLAND_DISPLAY="$NEWWAYLAND" \
NIRI_SOCKET="$RT/$NEWNIRI" \
WAFT_DAEMON_DIR="$REPO/target/debug" \
WAFT_DAEMON_SOCKET="$T/waft/daemon.sock" \
  "$REPO/target/debug/waft" daemon >"$T/daemon.log" 2>&1 &
DPID=$!
sleep 2
if ! test -S "$T/waft/daemon.sock"; then
  echo "FAIL: daemon did not bind the override socket $T/waft/daemon.sock"
  tail -5 "$T/daemon.log"
  kill -9 $DPID 2>/dev/null
  exit 1
fi
echo "daemon bound override socket: OK"

# GUI apps: WAFT_DAEMON_SOCKET override must point them at the TEST daemon
# even though XDG_RUNTIME_DIR (default client path) points at the LIVE dir.
# If the override were ignored, the launcher would show live-session windows.
GUI_BASE=(XDG_RUNTIME_DIR="$RT" WAYLAND_DISPLAY="$NEWWAYLAND" NIRI_SOCKET="$RT/$NEWNIRI" \
          WAFT_DAEMON_SOCKET="$T/waft/daemon.sock" RUST_LOG=warn)
env "${GUI_BASE[@]/RUST_LOG=warn/RUST_LOG=debug}" "$REPO/target/debug/waft-overview" >"$T/overview.log" 2>&1 &
OPID=$!
env "${GUI_BASE[@]}" "$REPO/target/debug/waft-launcher" >"$T/launcher.log" 2>&1 &
LPID=$!
env "${GUI_BASE[@]}" "$REPO/target/debug/waft-settings" >"$T/settings.log" 2>&1 &
SPID=$!
sleep 4

echo "--- overview show:"
env "${GUI_BASE[@]}" "$REPO/target/debug/waft-overview" show 2>&1 | head -2
sleep 2
env "${GUI_BASE[@]}" "$REPO/target/debug/waft-overview" show 2>&1 | head -2
sleep 2

echo "--- layers:"
WAYLAND_DISPLAY="$RT/$NEWWAYLAND" NIRI_SOCKET="$RT/$NEWNIRI" niri msg layers 2>&1 | head -40

WAYLAND_DISPLAY="$RT/$NEWWAYLAND" grim "$SHOTS/1-full.png" 2>/dev/null
sleep 1
WAYLAND_DISPLAY="$RT/$NEWWAYLAND" grim "$SHOTS/2-full.png" 2>/dev/null

kill $SPID $LPID $OPID $DPID 2>/dev/null
sleep 1.5
kill -9 $SPID $LPID $OPID $DPID 2>/dev/null
echo "=== daemon.log:"; tail -3 "$T/daemon.log"
echo "=== overview.log (show-related):"; grep -E "ipc|ShowOverlay|show" "$T/overview.log" | tail -8
echo "=== launcher.log:"; tail -3 "$T/launcher.log"
