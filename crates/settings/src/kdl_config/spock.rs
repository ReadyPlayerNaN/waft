use super::*;
use crate::startup::{StartupEntry, load_startup_entries, save_startup_entries};
use serde_json::json;
use std::fs;
#[path = "../../../../spec/trace.rs"]
mod trace;

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path().join("config.kdl");
    fs::write(&path, "prefer-no-csd\n").expect("config");
    (dir, path)
}
fn observe(trace: &mut trace::Trace, path: &Path, step: &str, accepted: bool) -> (bool, bool) {
    let file = KdlConfigFile::load(path).expect("intact KDL");
    let other = file
        .doc()
        .nodes()
        .iter()
        .any(|n| n.name().value() == "binds");
    let ours = !load_startup_entries(path).expect("startup").is_empty();
    trace.record(
        step,
        json!([]),
        json!({"other":other,"ours":ours,"accepted":accepted}),
    );
    assert!(
        file.doc()
            .nodes()
            .iter()
            .any(|n| n.name().value() == "prefer-no-csd")
    );
    (other, ours)
}
fn startup(path: &Path) -> Result<(), String> {
    save_startup_entries(
        path,
        &[StartupEntry {
            command: "fixture".into(),
            args: vec!["two words".into()],
        }],
    )
}
fn external(path: &Path) {
    crate::keyboard_shortcuts::save_binds(
        path,
        &[crate::keyboard_shortcuts::BindEntry {
            modifiers: vec![crate::keyboard_shortcuts::Modifier::Mod],
            key: "T".into(),
            action: crate::keyboard_shortcuts::BindAction::Spawn {
                command: "terminal".into(),
                args: vec![],
            },
            hotkey_overlay_title: None,
            allow_when_locked: false,
            repeat: None,
        }],
        &[],
    )
    .expect("keyboard edit");
}

#[test]
fn independently_saved_pages_preserve_each_other() {
    let (_dir, path) = fixture();
    let mut trace = trace::Trace::new("config_commit_pages");
    observe(&mut trace, &path, "init", false);
    external(&path);
    observe(&mut trace, &path, "external", false);
    let result = startup(&path);
    assert_eq!(
        observe(&mut trace, &path, "commit", result.is_ok()),
        (true, true)
    );
    assert_eq!(
        crate::keyboard_shortcuts::load_binds(&path)
            .expect("bindings")
            .entries[0]
            .key,
        "T"
    );
    assert_eq!(
        load_startup_entries(&path).expect("startup")[0].args,
        ["two words"]
    );
}
#[test]
fn stale_document_does_not_overwrite_newer_keyboard_edit() {
    let (_dir, path) = fixture();
    let mut trace = trace::Trace::new("config_commit_stale");
    let mut stale = KdlConfigFile::load(&path).expect("snapshot");
    observe(&mut trace, &path, "init", false);
    external(&path);
    observe(&mut trace, &path, "external", false);
    let mut node = kdl::KdlNode::new("spawn-at-startup");
    node.push(kdl::KdlEntry::new("fixture"));
    stale.doc_mut().nodes_mut().push(node);
    let result = stale.save();
    assert_eq!(
        observe(&mut trace, &path, "blocked", result.is_ok()),
        (true, false)
    );
    assert!(result.is_err());
    let retry = startup(&path);
    assert_eq!(
        observe(&mut trace, &path, "commit", retry.is_ok()),
        (true, true)
    );
}
fn interrupted(name: &str, backup: bool) {
    let (_dir, path) = fixture();
    let mut trace = trace::Trace::new(name);
    observe(&mut trace, &path, "init", false);
    let obstacle = if backup {
        path.with_extension("kdl.bak")
    } else {
        path.with_extension(format!("kdl.tmp-{}", std::process::id()))
    };
    fs::create_dir(&obstacle).expect("force failure");
    let before = fs::read(&path).expect("before");
    let result = startup(&path);
    assert_eq!(
        observe(&mut trace, &path, "blocked", result.is_ok()),
        (false, false)
    );
    assert!(result.is_err());
    assert_eq!(before, fs::read(&path).expect("unchanged"));
    fs::remove_dir(&obstacle).expect("unblock");
    let retry = startup(&path);
    assert_eq!(
        observe(&mut trace, &path, "commit", retry.is_ok()),
        (false, true)
    );
    assert_eq!(
        before,
        fs::read(path.with_extension("kdl.bak")).expect("backup")
    );
}
#[test]
fn failed_backup_prevents_write() {
    interrupted("config_commit_backup", true);
}
#[test]
fn failed_staging_preserves_original_then_retry_succeeds() {
    interrupted("config_commit_staging", false);
}
