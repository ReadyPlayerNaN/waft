#!/bin/bash
# Verify the NEW daemon binary (in-process hosting) in an isolated session
# (own D-Bus bus + own XDG_RUNTIME_DIR), without touching /usr/bin/waft.
set -u
REPO=/home/just-paja/Work/waft
T="$REPO/.e2e-rt"
rm -rf "$T"
mkdir -p "$T/waft"

XDG_RUNTIME_DIR="$T" dbus-run-session -- bash -c "
  export XDG_RUNTIME_DIR='$T' WAFT_DAEMON_DIR='$REPO/target/debug' RUST_LOG=warn
  cd '$REPO'
  ./target/debug/waft daemon >/dev/null 2>&1 &
  DPID=\$!
  sleep 1.5
  XDG_RUNTIME_DIR='$T' python3 '$REPO/.e2e-inproc-client.py'
  kill \$DPID 2>/dev/null
  wait \$DPID 2>/dev/null
"
RC=$?
rm -rf "$T"
exit $RC
