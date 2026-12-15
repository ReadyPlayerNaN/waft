//! E2E: `waft project open` from a non-project context (launcher path)
//! must land the browser in the project scope. Skips only without a
//! systemd user session; otherwise a missing marker FAILS the test.

use std::os::unix::fs::PermissionsExt;

/// Slice membership check (must match src/project_command.rs logic):
/// the project slice must appear as a whole path segment.
fn cgroup_contains_slice(text: &str, name: &str) -> bool {
    let slice = format!("waft-proj-{name}.slice");
    text.lines()
        .any(|line| line.split('/').any(|seg| seg == slice))
}

    /// E2E: `waft project open` from a non-project context must land the
/// browser in the project scope (launcher path). Uses a marker
/// "browser" that sleeps long enough to inspect its cgroup. Skipped
/// gracefully when no systemd user session is available.
#[test]
fn project_open_from_outside_lands_in_scope() {
    let Ok(dir) = std::env::temp_dir()
        .join(format!("waft-open-scope-{}", std::process::id()))
        .into_os_string()
        .into_string()
    else {
        return;
    };
    std::fs::create_dir_all(&dir).expect("mkdir");
    let marker = format!("{dir}/marker.sh");
    std::fs::write(&marker, "#!/bin/sh\nsleep 15\n").expect("write marker");
    // fs::write yields 0644: without the exec bit the in-scope spawn
    // fails with EACCES (surfaced in <project>/log/open.log) and the
    // marker never runs — the whole test silently proves nothing.
    std::fs::set_permissions(
        &marker,
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("chmod marker");

    let config_path = std::env::temp_dir().join(format!("waft-open-scope-cfg-{}.toml", std::process::id()));
    std::fs::write(
        &config_path,
        format!("[[projects]]\nname = \"opentest\"\nbrowser = [\"{marker}\"]\n"),
    )
    .expect("write config");

    // Reachability gate for the skip path: without a systemd user
    // session the scope wrap cannot work at all.
    let systemd_up = std::process::Command::new("systemctl")
        .args(["--user", "is-system-running"])
        .output()
        .map(|o| {
            o.status.success() || String::from_utf8_lossy(&o.stdout).trim() == "degraded"
        })
        .unwrap_or(false);
    if !systemd_up {
        eprintln!("skipping: no reachable systemd user session");
        return;
    }

    let exe = env!("CARGO_BIN_EXE_waft");
    let status = std::process::Command::new(exe)
        .env("WAFT_CONFIG_PATH", &config_path)
        .args(["project", "open", "opentest", "--", "about:blank"])
        .status()
        .expect("run waft project open");
    assert!(status.success(), "waft project open failed");

    // Retry until the scope + marker appear (systemd startup takes a
    // moment), up to 10s; past that the scope wrap is broken and the
    // test FAILS — "not found" is never an accepted outcome here.
    let mut found = false;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let output = std::process::Command::new("pgrep")
            .args(["-f", &marker])
            .output()
            .expect("pgrep");
        let pids = String::from_utf8_lossy(&output.stdout);
        for pid in pids.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(cgroup) = std::fs::read_to_string(format!("/proc/{pid}/cgroup")) else {
                continue;
            };
            if cgroup_contains_slice(&cgroup, "opentest") {
                found = true;
                break;
            }
        }
        if found {
            break;
        }
    }
    // Cleanup regardless of outcome. The project base dir lives under
    // the real XDG data dir (open.log diagnostics), so remove it too.
    let _ = std::process::Command::new("pkill").args(["-f", &marker]).status();
    let _ = std::fs::remove_file(&marker);
    let _ = std::fs::remove_file(&config_path);
    let _ = std::fs::remove_dir_all(&dir);
    if let Some(home) = std::env::var_os("HOME") {
        let _ = std::fs::remove_dir_all(std::path::PathBuf::from(home)
            .join(".local/share/waft/projects/opentest"));
    }
    assert!(
        found,
        "scope wrap broken: marker browser did not land in waft-proj-opentest.slice"
    );
}

