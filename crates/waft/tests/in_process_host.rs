//! In-process plugin hosting: entity flow, action flow and panic containment.
//!
//! The daemon hosts built-in plugins as supervised tasks inside its own
//! process with virtual daemon connections. These tests prove:
//! 1. a hosted identity serves entities and actions like any socket plugin,
//! 2. a plugin panic kills only the hosted runtime — the daemon survives,
//!    tears the identity down (EntityStale) and rebuilds it on a backoff.

use std::io::Write as _;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use waft::WaftDaemon;
use waft_plugin::{Entity, Plugin};
use waft_protocol::Urn;
use waft_protocol::handshake::HandshakeMessage;
use waft_protocol::message::{AppMessage, AppNotification};
use waft_protocol::transport::{read_framed, write_framed};

/// `panic_on_entities` true: the second and every later `get_entities` call
/// panics (the initial snapshot succeeds so the entity lands in the daemon
/// cache and a later death can be reported as `EntityStale`). The `notify`
/// action fires the entity notifier, which is the publish path running
/// inside the supervised runtime future itself.
struct DummyPlugin {
    urn: Urn,
    panic_on_entities: bool,
    entity_calls: AtomicUsize,
    notifier: Option<waft_plugin::EntityNotifier>,
}

#[async_trait::async_trait]
impl Plugin for DummyPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        let call = self.entity_calls.fetch_add(1, Ordering::SeqCst);
        if self.panic_on_entities && call >= 1 {
            panic!("boom from hosted plugin");
        }
        vec![Entity::new(self.urn.clone(), self.urn.entity_type(), &json!({"n": call as i64}))]
    }

    async fn handle_action(
        &self,
        _urn: Urn,
        action: String,
        _params: Value,
    ) -> anyhow::Result<Value> {
        if action == "notify"
            && let Some(notifier) = &self.notifier
        {
            notifier.notify();
        }
        Ok(json!({"echo": action}))
    }

    fn can_stop(&self) -> bool {
        false
    }
}

fn entry(name: &'static str, panic_on_entities: bool) -> waft_plugin_basics::BuiltinEntry {
    waft_plugin_basics::BuiltinEntry {
        name: name.to_string(),
        entity_types: vec![format!("{name}-thing")],
        description: format!("{name} test plugin"),
        exclusive_actions: vec![],
        build: Arc::new(move |notifier: waft_plugin::EntityNotifier| {
            let urn = Urn::parse(&format!("{name}/{name}-thing/default")).expect("valid URN");
            Box::pin(async move {
                Ok(Box::new(DummyPlugin {
                    urn,
                    panic_on_entities,
                    entity_calls: AtomicUsize::new(0),
                    notifier: Some(notifier),
                }) as Box<dyn Plugin>)
            }) as Pin<Box<dyn std::future::Future<Output = anyhow::Result<Box<dyn Plugin>>> + Send>>
        }),
    }
}

use std::pin::Pin;

fn frame<T: for<'de> serde::de::Deserialize<'de>>(stream: &mut UnixStream) -> Option<T> {
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .expect("set read timeout");
    read_framed(stream).ok().flatten()
}

fn send<T: serde::Serialize>(stream: &mut UnixStream, msg: &T) {
    write_framed(stream, msg).expect("write frame");
}

fn connect_app(sock: &std::path::Path) -> UnixStream {
    let mut stream = UnixStream::connect(sock).expect("connect to daemon");
    send(
        &mut stream,
        &HandshakeMessage::Hello(waft_protocol::handshake::Hello::app(
            "test-app",
            2,
            vec![],
        )),
    );
    let ack = frame::<HandshakeMessage>(&mut stream);
    assert!(
        matches!(ack, Some(HandshakeMessage::HelloAck(_))),
        "expected HelloAck, got {ack:?}"
    );
    stream
}

/// Collect frames until the deadline, keeping counters of interesting kinds.
fn collect(
    stream: &mut UnixStream,
    deadline: Instant,
) -> Vec<AppNotification> {
    let mut notifications = Vec::new();
    while Instant::now() < deadline {
        match frame::<AppNotification>(stream) {
            Some(n) => notifications.push(n),
            None => continue,
        }
    }
    notifications
}

#[allow(unsafe_code)] // env override is the documented daemon-socket hook
#[tokio::test(flavor = "multi_thread")]
async fn hosted_plugin_survives_panic_and_serves_actions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sock = dir.path().join("waft/daemon.sock");
    std::fs::create_dir_all(dir.path().join("waft")).expect("socket dir");

    let _ = env_logger::try_init();
    let daemon = WaftDaemon::with_hosted_entries(
        &sock,
        vec![entry("stable", false), entry("flaky", true)],
    )
    .expect("daemon started");
    tokio::spawn(daemon.run());

    let mut app = connect_app(&sock);

    // Subscribe to both hosted entity types; both identities start on demand
    // and publish their initial snapshots.
    send(&mut app, &AppMessage::Subscribe { entity_type: "stable-thing".to_string() });
    send(&mut app, &AppMessage::Subscribe { entity_type: "flaky-thing".to_string() });

    let notifications = collect(&mut app, Instant::now() + Duration::from_secs(5));
    let stable_update = notifications.iter().any(|n| matches!(n,
        AppNotification::EntityUpdated { urn, .. } if urn.as_str() == "stable/stable-thing/default"));
    assert!(stable_update, "stable identity published its entity: {notifications:?}");

    // The flaky identity published its initial snapshot (call #1).
    let flaky_update = notifications.iter().any(|n| matches!(n,
        AppNotification::EntityUpdated { urn, .. } if urn.as_str() == "flaky/flaky-thing/default"));
    assert!(flaky_update, "flaky identity published its entity: {notifications:?}");

    // The daemon serves the stable identity: Status returns a snapshot plus
    // completion marker.
    send(&mut app, &AppMessage::Status { entity_type: "stable-thing".to_string() });
    let notifications = collect(&mut app, Instant::now() + Duration::from_secs(5));
    assert!(
        notifications
            .iter()
            .any(|n| matches!(n, AppNotification::StatusComplete { entity_type }
                if entity_type == "stable-thing")),
        "daemon serves Status for the stable identity: {notifications:?}"
    );

    // Action flow works end-to-end through the virtual connection.
    let action_id = uuid::Uuid::new_v4();
    send(
        &mut app,
        &AppMessage::TriggerAction {
            urn: Urn::parse("stable/stable-thing/default").expect("valid URN"),
            action: "ping".to_string(),
            action_id,
            params: json!({}),
            timeout_ms: Some(5000),
        },
    );
    let notifications = collect(&mut app, Instant::now() + Duration::from_secs(5));
    assert!(
        notifications.iter().any(|n| matches!(n,
            AppNotification::ActionSuccess { action_id: id, .. } if *id == action_id)),
        "hosted action succeeded: {notifications:?}"
    );

    // Panic containment: the `notify` action makes the flaky plugin fire its
    // notifier, whose publish path panics on call #2. The supervised runtime
    // dies, the daemon tears the identity down (EntityStale) and rebuilds it
    // after the backoff — the entity reappears from the fresh instance.
    let notify_id = uuid::Uuid::new_v4();
    send(
        &mut app,
        &AppMessage::TriggerAction {
            urn: Urn::parse("flaky/flaky-thing/default").expect("valid URN"),
            action: "notify".to_string(),
            action_id: notify_id,
            params: json!({}),
            timeout_ms: Some(5000),
        },
    );
    let notifications = collect(&mut app, Instant::now() + Duration::from_secs(10));
    let stale = notifications.iter().any(|n| matches!(n,
        AppNotification::EntityStale { urn, .. } if urn.as_str() == "flaky/flaky-thing/default"));
    assert!(stale, "flaky identity reported EntityStale after its panic: {notifications:?}");

    let rebuilt = notifications.iter().any(|n| matches!(n,
        AppNotification::EntityUpdated { urn, .. } if urn.as_str() == "flaky/flaky-thing/default"));
    assert!(rebuilt, "flaky identity was rebuilt and republished: {notifications:?}");

    // The daemon survived the plugin panic and still serves Status.
    send(&mut app, &AppMessage::Status { entity_type: "stable-thing".to_string() });
    let notifications = collect(&mut app, Instant::now() + Duration::from_secs(5));
    assert!(
        notifications
            .iter()
            .any(|n| matches!(n, AppNotification::StatusComplete { entity_type }
                if entity_type == "stable-thing")),
        "daemon still serves Status after a hosted plugin panic: {notifications:?}"
    );

    let _unused = std::io::stdout().flush();
}
