use super::*;
use serde_json::json;
use waft_plugin::Plugin;
#[path = "../../../spec/trace.rs"]
mod trace;
mod choices;
mod profiles;

async fn replay(name: &str, steps: &[&str]) {
    let state = Arc::new(StdMutex::new(State::new()));
    let (tx, rx) = flume::unbounded();
    let plugin = tests::make_plugin(state.clone(), tx);
    plugin.process_ingress(tests::make_notification(7));
    let urn = waft_protocol::Urn::new("notifications", "notification", "7");
    let mut trace = trace::Trace::new(name);
    let mut closes = 0;
    let mut invoked = 0;
    for step in std::iter::once("init").chain(steps.iter().copied()) {
        match step {
            "init" => (),
            "retract" => plugin.process_close(7),
            _ => {
                let action = if step == "invoke" {
                    "invoke-action"
                } else {
                    step
                };
                plugin
                    .handle_action(urn.clone(), action.into(), json!({}))
                    .await
                    .expect("action");
            }
        }
        while let Ok(event) = rx.try_recv() {
            match event {
                OutboundEvent::NotificationClosed { id: 7, .. } => closes += 1,
                OutboundEvent::ActionInvoked { id: 7, .. } => invoked += 1,
                other => panic!("unexpected {other:?}"),
            }
        }
        let visible = state.lock_or_recover().panel_notifications.contains_key(&7);
        trace.record(
            step,
            json!([]),
            json!({"visible":visible,"closes":closes,"invoked":invoked}),
        );
    }
    assert_eq!(closes, 1);
    assert_eq!(invoked, usize::from(steps[0] == "invoke"));
}

#[tokio::test]
async fn delayed_dismiss_after_expiry() {
    replay("notification_end_dismiss", &["expire", "dismiss"]).await;
}
#[tokio::test]
async fn sender_close_after_dismissal() {
    replay("notification_end_retract", &["dismiss", "retract"]).await;
}
#[tokio::test]
async fn delayed_invocation_after_close() {
    replay("notification_end_invoke", &["retract", "invoke"]).await;
}
#[tokio::test]
async fn delayed_expiry_after_invocation() {
    replay("notification_end_expire", &["invoke", "expire"]).await;
}
