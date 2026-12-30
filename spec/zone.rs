//! Run only the named test under a different TZ. Never mutate the parent
//! environment or depend on a previously cached chrono::Local offset.
pub(super) fn under(zone: &str, check: impl FnOnce()) {
    if std::env::var("TZ").as_deref() == Ok(zone) {
        check();
        return;
    }
    let thread = std::thread::current();
    let test = thread.name().expect("test name");
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", test])
        .env("TZ", zone)
        .output()
        .expect("run isolated timezone test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{zone}: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
