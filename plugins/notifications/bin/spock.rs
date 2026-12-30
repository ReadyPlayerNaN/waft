use super::*;

#[test]
fn startup_recovers_deleted_profile() {
    use waft_protocol::entity::notification_filter::NotificationProfile;
    let mut t = trace::Trace::new("notify_state_boot");
    let profiles = [NotificationProfile {
        id: "work".into(),
        name: "Work".into(),
        rules: Default::default(),
    }];
    t.record("init", json!([]), json!({"accepted":false,"coherent":true}));
    let actual = startup_profile(Some("gone".into()), &profiles);
    t.record(
        "apply",
        json!([]),
        json!({"accepted":true,"coherent":actual=="work"}),
    );
    assert_eq!(actual, "work");
}
use serde_json::json;
use waft_plugin_notifications::{
    FilterActions, sound::policy::SoundPolicy, types::NotificationUrgency,
};
#[path = "../../../spec/trace.rs"]
mod trace;
fn scenario(name: &str, dnd: bool, enabled: bool, suppress: bool) {
    let mut t = trace::Trace::new(name);
    t.record("init", json!([]), json!({"blocked":false,"emitted":false}));
    let actions = FilterActions {
        sound: Some("fixture".into()),
        ..Default::default()
    };
    for blocked in [false, true] {
        let policy = SoundPolicy::new(config::SoundConfig {
            enabled: !blocked || enabled,
            ..Default::default()
        });
        let ctx = NotificationContext {
            app_name: None,
            urgency: NotificationUrgency::Normal,
            suppress_sound: blocked && suppress,
            sound_file: None,
            sound_name: None,
            category: None,
            dnd_active: blocked && dnd,
        };
        let result = decide_sound(&policy, &ctx, &actions);
        t.record(
            "decide",
            json!([blocked]),
            json!({"blocked":blocked,"emitted":matches!(result,SoundDecision::Play(_))}),
        );
        assert_eq!(
            result,
            if blocked {
                SoundDecision::Silent
            } else {
                SoundDecision::Play("fixture".into())
            }
        );
    }
}
#[test]
fn custom_sound_respects_dnd() {
    scenario("notify_output_dnd", true, true, false);
}
#[test]
fn custom_sound_respects_master() {
    scenario("notify_output_master", false, false, false);
}
#[test]
fn custom_sound_respects_sender() {
    scenario("notify_output_hint", false, true, true);
}
