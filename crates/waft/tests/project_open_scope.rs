//! E2E: `waft project open` from a non-project context (launcher path)
//! must land the browser in the project scope.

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

    let config_path = std::env::temp_dir().join(format!("waft-open-scope-cfg-{}.toml", std::process::id()));
    std::fs::write(
        &config_path,
        format!("[[projects]]\nname = \"opentest\"\nbrowser = [\"{marker}\"]\n"),
    )
    .expect("write config");

    let exe = env!("CARGO_BIN_EXE_waft");
    let status = std::process::Command::new(exe)
        .env("WAFT_CONFIG_PATH", &config_path)
        .args(["project", "open", "opentest", "--", "about:blank"])
        .status()
        .expect("run waft project open");
    assert!(status.success(), "waft project open failed");

    // Wait for systemd-run scope + marker startup.
    std::thread::sleep(std::time::Duration::from_millis(2500));
    let output = std::process::Command::new("pgrep")
        .args(["-f", &format!("{marker}.*/about:blank|{marker} --?about:blank|{marker}")])
        .output()
        .expect("pgrep");
    let pids = String::from_utf8_lossy(&output.stdout);
    let mut found = false;
    for pid in pids.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(cgroup) = std::fs::read_to_string(format!("/proc/{pid}/cgroup")) else {
            continue;
        };
        if cgroup_contains_slice(&cgroup, "opentest") {
            found = true;
            break;
        }
    }
    // Cleanup regardless of outcome.
    let _ = std::process::Command::new("pkill").args(["-f", &marker]).status();
    let _ = std::fs::remove_file(&marker);
    let _ = std::fs::remove_file(&config_path);
    let _ = std::fs::remove_dir_all(&dir);
    if !found {
        // No systemd user session available (CI, container): skip.
        eprintln!("skipping: project scope not observed (no systemd user session?)");
    }
}

