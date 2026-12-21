#!/usr/bin/env python3
"""Isolated integration probe. Set TMPDIR to a private scratch filesystem."""

import json, os, pathlib, shlex, signal, subprocess, tempfile, time

bin_dir = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve() / "debug"
base = pathlib.Path(tempfile.mkdtemp(prefix="wn-", dir=os.environ["TMPDIR"]))
print("Artifacts:", base, flush=True)
env = dict(os.environ)
for key in (
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "NIRI_SOCKET",
    "WAFT_DAEMON_SOCKET",
    "WAFT_NIRI_SOCKET",
    "WAYLAND_SOCKET",
):
    env.pop(key, None)
for key, sub in [
    ("XDG_RUNTIME_DIR", "run"),
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_STATE_HOME", "state"),
    ("XDG_CACHE_HOME", "cache"),
    ("HOME", "home"),
    ("WAFT_DAEMON_DIR", "bin"),
]:
    p = base / sub
    p.mkdir(mode=0o700)
    env[key] = str(p)
env.update(
    DBUS_SESSION_BUS_ADDRESS="unix:path=" + str(base / "bus"),
    GDK_BACKEND="wayland",
    GSK_RENDERER="cairo",
    GTK_A11Y="none",
    RUST_LOG="info",
    PATH=str(bin_dir) + ":" + env["PATH"],
)
run = base / "run"
processes = []


def start(name, args, e):
    f = open(base / (name + ".log"), "wb")
    p = subprocess.Popen(args, env=e, stdout=f, stderr=f, start_new_session=True)
    f.close()
    processes.append(p)
    return p


def cmd(args, e=env):
    return subprocess.check_output(
        args, env=e, text=True, timeout=8, stderr=subprocess.DEVNULL
    ).strip()


def wait(check):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        try:
            r = check()
            if r:
                return r
        except (subprocess.SubprocessError, OSError, IndexError):
            pass
        time.sleep(0.1)
    raise AssertionError("timeout: " + str(check))


def query(e, t):
    args = [str(bin_dir / "waft"), "query", "--json", t]
    if "WAYLAND_DISPLAY" not in e:
        args = ["script", "-qec", "test -t 0 && exec " + shlex.join(args), "/dev/null"]
    return json.loads(cmd(args, e))


def windows(e):
    return json.loads(cmd(["niri", "msg", "--json", "windows"], e))


try:
    for plugin in ("notifications", "niri"):
        (base / "bin" / ("waft-" + plugin + "-daemon")).symlink_to(
            bin_dir / ("waft-" + plugin + "-daemon")
        )
    start(
        "bus",
        [
            "dbus-daemon",
            "--session",
            "--nofork",
            "--address=" + env["DBUS_SESSION_BUS_ADDRESS"],
        ],
        env,
    )
    wait(lambda: (base / "bus").exists())
    daemon = start(
        "daemon",
        [bin_dir / "waft", "daemon"],
        dict(env, XDG_DATA_DIRS=str(base / "data")),
    )
    cmd(["gdbus", "wait", "--session", "org.freedesktop.Notifications"])
    cmd(
        [
            "gdbus",
            "call",
            "--session",
            "-d",
            "org.freedesktop.Notifications",
            "-o",
            "/org/freedesktop/Notifications",
            "-m",
            "org.freedesktop.Notifications.Notify",
            "Probe",
            "0",
            "",
            "headless-proof",
            "body",
            "[]",
            "{}",
            "0",
        ]
    )
    # The D-Bus reply can precede publication on the Waft socket.
    wait(lambda: any(x["data"]["title"] == "headless-proof" for x in query(env, "notification")))
    start(
        "parent",
        [
            "mutter",
            "--headless",
            "--no-x11",
            "--virtual-monitor",
            "1024x768",
            "--wayland-display",
            "parent",
        ],
        env,
    )
    wait(lambda: (run / "parent").exists())

    def notification_owner():
        return cmd(
            [
                "gdbus",
                "call",
                "--session",
                "-d",
                "org.freedesktop.DBus",
                "-o",
                "/org/freedesktop/DBus",
                "-m",
                "org.freedesktop.DBus.GetNameOwner",
                "org.freedesktop.Notifications",
            ]
        )

    owner = notification_owner()
    wait(lambda: query(env, "clock"))
    assert query(env, "window") == []
    sessions = []
    apps = base / "data/applications"
    apps.mkdir()
    probe = base / "probe.py"
    probe.write_text(
        """#!/usr/bin/python\nimport gi,os\ngi.require_version("Gtk","4.0")\nfrom gi.repository import Gtk\na=Gtk.Application(application_id="dev.waft.Probe"+os.environ["WAYLAND_DISPLAY"].replace("-",""))\ndef activate(a):\n w=Gtk.ApplicationWindow(application=a,title="Probe "+os.environ["WAYLAND_DISPLAY"]);w.present()\na.connect("activate",activate);a.run(None)\n"""
    )
    probe.chmod(0o700)
    (apps / "goal-probe.desktop").write_text(
        "[Desktop Entry]\nType=Application\nName=SessionProofApplication\nExec="
        + str(probe)
        + "\n"
    )
    for i in range(2):
        config = base / f"niri{i}.kdl"
        config.write_text("animations { off; }\nhotkey-overlay { skip-at-startup; }\n")
        p = start(
            f"niri{i}", ["niri", "-c", config], dict(env, WAYLAND_DISPLAY="parent")
        )
        sock = wait(lambda: next(iter(run.glob(f"niri.*.{p.pid}.sock")), None))
        wl = sock.name.split(".")[1]
        e = dict(env, WAYLAND_DISPLAY=wl, NIRI_SOCKET=str(sock))
        sessions.append((p, e))
        (base / f"outputs{i}.json").write_text(
            cmd(["niri", "msg", "--json", "outputs"], e)
        )
        cmd([bin_dir / "waft"], e)  # compositor startup hook is idempotent
        assert any(
            row["data"]["title"] == "headless-proof" for row in query(e, "notification")
        )
        start(f"launcher{i}", [bin_dir / "waft-launcher"], e)
        wait(
            lambda: any(
                "SessionProofApplication" in str(obj["data"]) for obj in query(e, "app")
            )
        )
        time.sleep(0.6)
        cmd(["wtype", "SessionProofApplication"], e)
        time.sleep(0.25)
        cmd(["wtype", "-k", "Return"], e)
        wait(lambda: any(w["title"] == "Probe " + wl for w in windows(e)))
        print("launcher", i, wl, "ok", flush=True)
    for i, (_, e) in enumerate(sessions):
        viewer = bin_dir / "waft-activity-viewer"
        start(f"viewer{i}", [viewer], e)
        def viewer_ids():
            return [w["id"] for w in windows(e) if "activity-viewer" in (w["app_id"] or "")]
        original = wait(viewer_ids)
        assert len(original) == 1
        cmd([viewer], e)
        assert viewer_ids() == original
        print("activity viewer", i, "local window reused", flush=True)
        start(f"settings{i}", [bin_dir / "waft-settings", "--page", "display"], e)
        start(f"overview{i}", [bin_dir / "waft-overview"], e)
        wait(lambda: any("waft.settings" in (w["app_id"] or "") for w in windows(e)))
        wait(lambda: query(e, "display-output"))
        entities = query(e, "window")
        assert "Probe " + e["WAYLAND_DISPLAY"] in str(entities)
        assert "Probe " + sessions[1 - i][1]["WAYLAND_DISPLAY"] not in str(entities)

    def scale(e):
        return json.loads(cmd(["niri", "msg", "--json", "outputs"], e))["winit"][
            "logical"
        ]["scale"]

    def focused(e):
        return next((w["title"] for w in windows(e) if w["is_focused"]), None)

    for i, (_, e) in enumerate(sessions):
        other = sessions[1 - i][1]
        wl = e["WAYLAND_DISPLAY"]
        st = (run / wl).stat()
        probe = next(w for w in windows(e) if w["title"] == "Probe " + wl)
        settings = next(w for w in windows(e) if "waft.settings" in (w["app_id"] or ""))
        for app, pct in [("settings", 125)]:
            name = f"com.waft.{app}.s{st.st_dev:x}_{st.st_ino:x}"
            path = "/" + name.replace(".", "/")
            call = ["gdbus", "call", "--session", "-d", name, "-o"]
            menu = wait(
                lambda: (
                    (s if "Probe " + wl in s else None)
                    if (
                        s := cmd(
                            call
                            + [
                                path + "/menus/menubar",
                                "-m",
                                "org.gtk.Menus.Start",
                                "[0,1,2,3,4,5,6,7,8,9]",
                            ],
                            e,
                        )
                    )
                    else None
                )
            )
            assert "Probe " + other["WAYLAND_DISPLAY"] not in menu and "winit" in menu
            (base / f"{app}{i}-menu.txt").write_text(menu)
            cmd(
                ["niri", "msg", "action", "focus-window", "--id", str(settings["id"])],
                e,
            )
            before = focused(other)
            assert focused(e) != probe["title"]
            cmd(
                [
                    "gapplication",
                    "action",
                    name,
                    "session-focus",
                    repr("niri/window/" + str(probe["id"])),
                ],
                e,
            )
            wait(lambda: focused(e) == probe["title"])
            assert focused(other) == before
            baseline = scale(other)
            assert scale(e) != pct / 100
            cmd(
                [
                    "gapplication",
                    "action",
                    name,
                    "session-scale",
                    f"('niri/display-output/winit', uint32 {pct})",
                ],
                e,
            )
            wait(lambda: scale(e) == pct / 100)
            assert scale(other) == baseline
            print(app, i, "menu, focus, scale OK", flush=True)
    p, _ = sessions[0]
    p.terminate()
    p.wait(timeout=8)
    assert query(sessions[1][1], "display-output")
    assert [x["data"]["title"] for x in query(env, "notification")].count(
        "headless-proof"
    ) == 1
    assert notification_owner() == owner
    assert query(env, "clock")
    assert query(env, "window") == []
    cmd(
        [
            "gapplication",
            "action",
            name,
            "session-scale",
            "('niri/display-output/winit', uint32 100)",
        ],
        e,
    )
    wait(lambda: scale(e) == 1.0)
    print(
        "user notifications, surviving Settings output control and terminal query OK",
        flush=True,
    )
finally:
    for p in reversed(processes):
        if p.poll() is None:
            try:
                os.killpg(p.pid, signal.SIGTERM)
                p.wait(timeout=2)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                if p.poll() is None:
                    os.killpg(p.pid, signal.SIGKILL)
