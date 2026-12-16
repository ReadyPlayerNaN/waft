#!/bin/bash
# Full-stack GUI test of the NEW daemon (in-process hosting) inside a nested
# niri session. Daemon + GUI apps all run on an ISOLATED D-Bus session, so
# GTK single-instance cannot forward activation to the user's live apps.
set -u
REPO=/home/just-paja/Work/waft
RT=/run/user/1000
T="$REPO/.e2e-rt"
SHOTS="$REPO/.e2e-niri-shots"
rm -rf "$T" "$SHOTS"
mkdir -p "$T/waft" "$SHOTS"

# minimal nested compositor config (no binds/spawn-at-startup)
cat > "$T/niri-test.kdl" <<'KDL'
hotkey-overlay {
    skip-at-startup;
}
KDL

MARKER="$T/.marker"
touch "$MARKER"
niri -c "$T/niri-test.kdl" >"$T/niri.log" 2>&1 &
NIRI_PID=$!

NEWWAYLAND=""; NEWNIRI=""
for i in $(seq 1 40); do
  sleep 0.25
  NEWWAYLAND=$(find "$RT" -maxdepth 1 -name 'wayland-*' -newer "$MARKER" -printf '%f\n' 2>/dev/null | grep -E '^wayland-[0-9]+$' | head -1)
  NEWNIRI=$(find "$RT" -maxdepth 1 -name 'niri.*.sock' -newer "$MARKER" -printf '%f\n' 2>/dev/null | head -1)
  [ -n "$NEWWAYLAND" ] && [ -n "$NEWNIRI" ] && break
done
if [ -z "$NEWWAYLAND" ] || [ -z "$NEWNIRI" ]; then
  echo "FAIL: nested niri did not create sockets"
  kill $NIRI_PID 2>/dev/null
  rm -rf "$T"
  exit 1
fi
echo "nested niri: WAYLAND_DISPLAY=$NEWWAYLAND NIRI_SOCKET=$NEWNIRI"

XDG_RUNTIME_DIR="$RT" dbus-run-session -- bash "$REPO/.e2e-niri-inner.sh" \
  "$REPO" "$T" "$RT" "$NEWWAYLAND" "$NEWNIRI" "$SHOTS" 2>&1 | head -200

kill $NIRI_PID 2>/dev/null
wait $NIRI_PID 2>/dev/null
rm -rf "$T"
echo "done — screenshots in $SHOTS"
