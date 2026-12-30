use super::*;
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
