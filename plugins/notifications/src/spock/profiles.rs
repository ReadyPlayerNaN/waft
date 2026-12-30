use super::*;
use std::fs;
use waft_protocol::Urn;

// Settings actions use process-global XDG paths. Run only the named test
// in a child with private paths rather than changing the test runner's env.
fn isolated() -> bool {
    let thread = std::thread::current();
    let name = thread.name().expect("named test thread");
    if std::env::var("WAFT_NOTIFICATION_FIXTURE").as_deref() == Ok(name) {
        return true;
    }
    let dir = tempfile::tempdir().expect("create isolated notification fixture");
    let out = std::process::Command::new(std::env::current_exe().expect("find test binary"))
        .args(["--exact", name])
        .env("WAFT_NOTIFICATION_FIXTURE", name)
        .env("WAFT_CONFIG_PATH", dir.path().join("config.toml"))
        .env("XDG_DATA_HOME", dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .expect("run isolated notification test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{stdout} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    false
}
fn profile(id: &str) -> NotificationProfile {
    NotificationProfile {
        id: id.into(),
        name: id.into(),
        rules: Default::default(),
    }
}
fn fixture() -> NotificationsPlugin {
    let p = tests::make_plugin(Arc::new(StdMutex::new(State::new())), flume::unbounded().0);
    *p.profiles.lock_or_recover() = vec![profile("work"), profile("home")];
    *p.active_profile_id.lock_or_recover() = "work".into();
    filter::save_active_profile("work").expect("seed active notification profile");
    p.sync_config_to_toml().expect("persist fixture profiles");
    p
}
fn selected(p: &NotificationsPlugin, id: &str) -> bool {
    let entities = p.get_entities();
    entities
        .iter()
        .any(|e| e.entity_type == "active-profile" && e.data["profile_id"] == id)
        && entities
            .iter()
            .any(|e| e.entity_type == "notification-profile" && e.data["id"] == id)
        && filter::load_active_profile().as_deref() == Some(id)
}
fn begin(name: &str) -> trace::Trace {
    let mut t = trace::Trace::new(name);
    t.record("init", json!([]), json!({"accepted":false,"coherent":true}));
    t
}
fn finish(t: &mut trace::Trace, step: &str, accepted: bool, coherent: bool) {
    t.record(
        step,
        json!([]),
        json!({"accepted":accepted,"coherent":coherent}),
    );
    assert_eq!((accepted, coherent), (step == "apply", true));
}
async fn action(p: &NotificationsPlugin, id: &str, verb: &str, data: serde_json::Value) -> bool {
    let ty = if verb == "set-profile" {
        "active-profile"
    } else {
        "notification-profile"
    };
    p.handle_action(Urn::new("notifications", ty, id), verb.into(), data)
        .await
        .is_ok()
}
#[tokio::test]
async fn absent_profile_cannot_disable_filters() {
    if !isolated() {
        return;
    }
    let p = fixture();
    let mut t = begin("notify_state_missing");
    let ok = action(&p, "default", "set-profile", json!({"profile_id":"gone"})).await;
    finish(&mut t, "reject", ok, selected(&p, "work"));
}
#[tokio::test]
async fn update_cannot_rekey_profile() {
    if !isolated() {
        return;
    }
    let p = fixture();
    let mut t = begin("notify_state_rekey");
    let ok = action(&p, "work", "update-profile", json!(profile("home"))).await;
    finish(
        &mut t,
        "reject",
        ok,
        selected(&p, "work")
            && config::load_filter_config()
                .1
                .iter()
                .any(|v| v.id == "work"),
    );
}
#[tokio::test]
async fn deleting_selected_profile_falls_back() {
    if !isolated() {
        return;
    }
    let p = fixture();
    let mut t = begin("notify_state_delete");
    let ok = action(&p, "work", "delete-profile", json!({})).await;
    finish(
        &mut t,
        "apply",
        ok,
        selected(&p, "home") && config::load_filter_config().1.len() == 1,
    );
}
#[tokio::test]
async fn live_handle_follows_switch_and_edit() {
    if !isolated() {
        return;
    }
    let p = fixture();
    let mut t = begin("notify_state_switch");
    let handle = p.filter_handle();
    let ok = action(&p, "default", "set-profile", json!({"profile_id":"home"})).await;
    finish(
        &mut t,
        "apply",
        ok,
        selected(&p, "home") && !handle.get_filter_actions(Some("chat")).no_toast,
    );
    let mut next = profile("home");
    next.rules.insert(
        "chat".into(),
        GroupRule {
            hide: RuleValue::Off,
            no_toast: RuleValue::On,
            no_sound: RuleValue::Off,
            sound: None,
        },
    );
    let ok = action(&p, "home", "update-profile", json!(next)).await;
    finish(
        &mut t,
        "apply",
        ok,
        handle.get_filter_actions(Some("chat")).no_toast
            && config::load_filter_config()
                .1
                .iter()
                .any(|v| v.id == "home" && v.rules.contains_key("chat")),
    );
}
#[tokio::test]
async fn unparseable_config_rejects_profile_edit() {
    if !isolated() {
        return;
    }
    let p = fixture();
    let mut t = begin("notify_state_invalid");
    let path = waft_config::Config::config_path().expect("isolated notification config path");
    fs::write(&path, "broken = [").expect("seed invalid notification config");
    let mut changed = profile("work");
    changed.name = "renamed".into();
    let ok = action(&p, "work", "update-profile", json!(changed)).await;
    finish(
        &mut t,
        "reject",
        ok,
        fs::read_to_string(path).expect("read rejected config") == "broken = ["
            && p.profiles.lock_or_recover()[0].name == "work",
    );
}
#[test]
fn sound_defaults_preserve_per_app_rules() {
    if !isolated() {
        return;
    }
    let mut t = begin("notify_state_rules");
    let path = waft_config::Config::config_path().expect("isolated notification config path");
    fs::write(
        &path,
        "[[plugins]]\nid='plugin::notifications'\n[plugins.sounds]\nenabled=true\n[[plugins.sounds.rules]]\napp_name='mail'\nsound='silent'\n",
    )
    .expect("seed per-app sound rule");
    let mut sound = config::load_sound_config();
    assert_eq!(sound.rules.len(), 1);
    sound.enabled = false;
    let ok = filter::toml_sync::write_sound_config(&sound).is_ok();
    let saved = config::load_sound_config();
    finish(
        &mut t,
        "apply",
        ok,
        !saved.enabled && saved.rules.len() == 1 && saved.rules[0].app_name == "mail",
    );
}
#[tokio::test]
async fn recording_toggle_reaches_settings_entity() {
    if !isolated() {
        return;
    }
    let p = fixture();
    let mut t = trace::Trace::new("notify_record_entity");
    for (step, expected) in [("init", false), ("toggle", true), ("toggle", false)] {
        if step != "init" {
            p.handle_action(
                Urn::new("notifications", "recording", "default"),
                "toggle".into(),
                json!({}),
            )
            .await
            .expect("toggle notification recording");
        }
        let active = p.recorder().is_active();
        let safe = p
            .get_entities()
            .iter()
            .any(|e| e.entity_type == "recording" && e.data["active"] == active);
        t.record(
            step,
            json!([expected]),
            json!({"active":active,"safe":safe}),
        );
        assert_eq!((active, safe), (expected, true));
    }
}
