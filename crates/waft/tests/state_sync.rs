//! Regression coverage for snapshot ordering and subscription/stop races.
use std::collections::HashSet;
use std::time::Duration;

use serial_test::serial;
use waft_protocol::{AppMessage, AppNotification, PluginCommand, PluginMessage, Urn};
use waft_test_harness::{TestApp, TestDaemon, TestPlugin};

const TIMEOUT: Duration = Duration::from_secs(2);

async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
#[serial]
async fn large_snapshots_complete_and_live_updates_follow_in_order() {
    let daemon = TestDaemon::start().await;
    let mut plugin = TestPlugin::connect(&daemon.socket_path).await;
    for i in 0..100 {
        plugin
            .send_entity(
                Urn::new("test-plugin", "test-entity", &i.to_string()),
                "test-entity",
                serde_json::json!({"value": i}),
            )
            .await;
    }
    settle().await;
    for negotiated in [false, true] {
        let mut app = TestApp::connect(&daemon.socket_path).await;
        if negotiated {
            app.handshake("snapshot-test").await;
        }
        app.subscribe("test-entity").await;
        app.send(&AppMessage::Status {
            entity_type: "test-entity".into(),
        })
        .await;
        // Let the snapshot queue before sending a newer value for the same URN.
        settle().await;
        let urn = Urn::new("test-plugin", "test-entity", "0");
        plugin
            .send_entity(
                urn.clone(),
                "test-entity",
                serde_json::json!({"value": 999}),
            )
            .await;
        let mut seen = HashSet::new();
        loop {
            match app.recv_timeout(TIMEOUT).await.expect("snapshot message") {
                AppNotification::EntityUpdated {
                    urn, entity_type, ..
                } => {
                    assert_eq!(entity_type.is_none(), negotiated);
                    assert!(
                        seen.insert(urn.as_str().to_string()),
                        "duplicate snapshot member"
                    );
                }
                AppNotification::StatusComplete { entity_type } => {
                    assert_eq!(entity_type, "test-entity");
                    break;
                }
                other => panic!("unexpected snapshot message: {other:?}"),
            }
        }
        assert_eq!(seen.len(), 100);
        match app.recv_timeout(TIMEOUT).await.expect("live update") {
            AppNotification::EntityUpdated {
                urn: updated, data, ..
            } => {
                assert_eq!(updated, urn);
                assert_eq!(data["value"], 999);
            }
            other => panic!("expected live update after completion, got {other:?}"),
        }
    }
    daemon.shutdown().await;
}

#[tokio::test]
#[serial]
async fn new_subscriber_invalidates_in_flight_stop_response() {
    let daemon = TestDaemon::start().await;
    let mut plugin = TestPlugin::connect(&daemon.socket_path).await;
    let urn = Urn::new("test-plugin", "test-entity", "1");
    plugin
        .send_entity(urn.clone(), "test-entity", serde_json::json!({"value": 1}))
        .await;
    settle().await;
    let mut old_app = TestApp::connect(&daemon.socket_path).await;
    old_app.subscribe("test-entity").await;
    old_app
        .send(&AppMessage::Unsubscribe {
            entity_type: "test-entity".into(),
        })
        .await;
    assert!(matches!(
        plugin.recv_timeout(TIMEOUT).await,
        Some(PluginCommand::CanStop)
    ));
    let mut app = TestApp::connect(&daemon.socket_path).await;
    app.subscribe("test-entity").await;
    settle().await;
    plugin
        .send(&PluginMessage::StopResponse { can_stop: true })
        .await;
    settle().await;
    app.send(&AppMessage::Status {
        entity_type: "test-entity".into(),
    })
    .await;
    assert!(matches!(
        app.recv_timeout(TIMEOUT).await,
        Some(AppNotification::EntityUpdated { .. })
    ));
    assert!(matches!(
        app.recv_timeout(TIMEOUT).await,
        Some(AppNotification::StatusComplete { .. })
    ));
    plugin
        .send_entity(urn, "test-entity", serde_json::json!({"value": 2}))
        .await;
    match app
        .recv_timeout(TIMEOUT)
        .await
        .expect("provider still connected")
    {
        AppNotification::EntityUpdated { data, .. } => assert_eq!(data["value"], 2),
        other => panic!("unexpected live message: {other:?}"),
    }
    // A subsequent stop with no demand must still be honored.
    app.send(&AppMessage::Unsubscribe {
        entity_type: "test-entity".into(),
    })
    .await;
    assert!(matches!(
        plugin.recv_timeout(TIMEOUT).await,
        Some(PluginCommand::CanStop)
    ));
    plugin
        .send(&PluginMessage::StopResponse { can_stop: true })
        .await;
    settle().await;
    app.send(&AppMessage::Status {
        entity_type: "test-entity".into(),
    })
    .await;
    assert!(matches!(
        app.recv_timeout(TIMEOUT).await,
        Some(AppNotification::StatusComplete { .. })
    ));
    daemon.shutdown().await;
}
