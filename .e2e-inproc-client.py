"""E2E client for the isolated in-process daemon test."""
import json
import os
import socket
import struct
import time

sock_path = os.environ["XDG_RUNTIME_DIR"] + "/waft/daemon.sock"


def frame(s):
    h = b""
    while len(h) < 4:
        c = s.recv(4 - len(h))
        if not c:
            return None
        h += c
    (n,) = struct.unpack(">I", h)
    d = b""
    while len(d) < n:
        c = s.recv(n - len(d))
        if not c:
            return None
        d += c
    return json.loads(d)


def snd(s, o):
    raw = json.dumps(o).encode()
    s.sendall(struct.pack(">I", len(raw)) + raw)


s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(sock_path)
snd(s, {"type": "Hello", "role": "app", "implementation": "e2e",
        "min_version": 2, "max_version": 2, "capabilities": []})
frame(s)

# hosted identities start on demand
snd(s, {"type": "Subscribe", "entity_type": "clock"})
snd(s, {"type": "Subscribe", "entity_type": "app"})
snd(s, {"type": "Status", "entity_type": "clock"})
snd(s, {"type": "Status", "entity_type": "app"})

found = set()
completes = set()
xdg = 0
deadline = time.time() + 8
while time.time() < deadline:
    s.settimeout(0.5)
    try:
        m = frame(s)
    except Exception:
        continue
    if m is None:
        break
    t = m.get("type")
    if t == "EntityUpdated":
        u = m["urn"]["raw"]
        found.add(u)
        if u.startswith("xdg-apps/app/"):
            xdg += 1
    if t == "StatusComplete":
        completes.add(m["entity_type"])

ok_clock = "clock/clock/default" in found
ok_internal = "internal-apps/app/waft-settings" in found
ok_xdg = xdg >= 100
ok_complete = {"clock", "app"} <= completes
print(f"clock: {ok_clock}, internal-apps: {ok_internal}, xdg-apps count: {xdg}, status-complete: {sorted(completes)}")

# hostile action: nonexistent action + u64::MAX timeout against a hosted identity
snd(s, {"type": "TriggerAction",
        "urn": {"raw": "clock/clock/default"},
        "action": "nonexistent",
        "action_id": "22222222-2222-2222-2222-222222222222",
        "params": {},
        "timeout_ms": 18446744073709551615})
got_reply = None
deadline = time.time() + 6
while time.time() < deadline and got_reply is None:
    s.settimeout(0.5)
    try:
        m = frame(s)
    except Exception:
        continue
    if m and m.get("type") in ("ActionSuccess", "ActionError") \
            and m.get("action_id") == "22222222-2222-2222-2222-222222222222":
        got_reply = m["type"]
print(f"hostile action (u64::MAX timeout) -> reply: {got_reply!r}")

# unknown URN -> immediate ActionError from the daemon itself
snd(s, {"type": "TriggerAction",
        "urn": {"raw": "nonsense/nope/x"},
        "action": "whatever",
        "action_id": "33333333-3333-3333-3333-333333333333",
        "params": {},
        "timeout_ms": 1000})
not_found = False
deadline = time.time() + 5
while time.time() < deadline and not not_found:
    s.settimeout(0.5)
    try:
        m = frame(s)
    except Exception:
        continue
    if m and m.get("type") == "ActionError" \
            and m.get("action_id") == "33333333-3333-3333-3333-333333333333" \
            and "no plugin found" in m.get("error", ""):
        not_found = True
print(f"unknown URN -> ActionError no-plugin-found: {not_found}")

# daemon still serves after everything
snd(s, {"type": "Status", "entity_type": "clock"})
alive = False
deadline = time.time() + 5
while time.time() < deadline and not alive:
    s.settimeout(0.5)
    try:
        m = frame(s)
    except Exception:
        continue
    if m and m.get("type") == "StatusComplete":
        alive = True
print(f"daemon alive after hostile action: {alive}")

verdict = ok_clock and ok_internal and ok_xdg and ok_complete \
    and got_reply == "ActionSuccess" and not_found and alive
print("VERDICT:", "PASS" if verdict else "FAIL")
