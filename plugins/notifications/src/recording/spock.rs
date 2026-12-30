use super::*;
use crate::trace;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

fn observe(t: &mut trace::Trace, step: &str, expected: bool, r: &NotificationRecorder, safe: bool) {
    let active = r.is_active();
    t.record(
        step,
        json!([expected]),
        json!({"active":active,"safe":safe}),
    );
    assert_eq!((active, safe), (expected, true));
}
fn fixture(name: &str) -> (tempfile::TempDir, NotificationRecorder, trace::Trace) {
    let dir = tempfile::tempdir().expect("create recorder fixture directory");
    let r = NotificationRecorder {
        active: Default::default(),
        log_path: dir.path().join("fixture.jsonl"),
    };
    let mut t = trace::Trace::new(name);
    observe(&mut t, "init", false, &r, !r.log_path.exists());
    (dir, r, t)
}
#[test]
fn stop_and_restart_are_session_boundaries() {
    let (_dir, r, mut t) = fixture("notify_record_stop");
    let n = tests::make_test_notification();
    r.set_active(true);
    r.record(&n, "first");
    let saved = fs::read(&r.log_path).expect("read recorded session");
    observe(&mut t, "toggle", true, &r, !saved.is_empty());
    r.set_active(false);
    r.record(&n, "second");
    observe(
        &mut t,
        "toggle",
        false,
        &r,
        fs::read(&r.log_path).expect("read stopped session") == saved,
    );
    r.set_active(true);
    observe(
        &mut t,
        "toggle",
        true,
        &r,
        fs::read(&r.log_path)
            .expect("read fresh session")
            .is_empty(),
    );
}
#[test]
fn fresh_session_is_private_even_with_legacy_log() {
    let (_dir, r, mut t) = fixture("notify_record_private");
    fs::write(&r.log_path, "previous").expect("seed legacy recording");
    fs::set_permissions(&r.log_path, fs::Permissions::from_mode(0o644))
        .expect("set legacy recording permissions");
    r.set_active(true);
    r.record(&tests::make_test_notification(), "fixture");
    observe(
        &mut t,
        "toggle",
        true,
        &r,
        fs::metadata(&r.log_path)
            .expect("stat fresh recording")
            .permissions()
            .mode()
            & 0o077
            == 0,
    );
}
#[test]
fn failed_reset_cannot_claim_active_session() {
    let (_dir, r, mut t) = fixture("notify_record_failure");
    fs::create_dir(&r.log_path).expect("block log creation with a directory");
    r.set_active(true);
    observe(&mut t, "toggle", false, &r, r.log_path.is_dir());
}
