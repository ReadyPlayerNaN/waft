//! Bundle supervisor integration test.
//!
//! Proves the bundled middle ground's crash containment (variant B): a
//! hosted runtime that dies with an error is rebuilt and reconnected by its
//! supervisor while the sibling identity's connection stays untouched.
//!
//! Harness: a fake daemon on a tempdir Unix socket. The bundle hosts two
//! dummy plugins ("stable", "flaky"). The fake daemon rejects "flaky"'s
//! first handshake with HelloError (runtime.run() bails with Err), then
//! accepts the supervisor's reconnect and completes the handshake. Meanwhile
//! "stable" keeps its single connection and answers a triggered action.

use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use serde_json::json;
use uuid::Uuid;
use waft_plugin::{BundlePluginEntry, BundlePluginManifestEntry, BundleRunner, Entity, Plugin};
use waft_protocol::handshake::HandshakeMessage;
use waft_protocol::message::{PluginCommand, PluginMessage};
use waft_protocol::transport::{read_framed, write_framed};
use waft_protocol::Urn;

struct DummyPlugin {
    urn: Urn,
}

#[async_trait::async_trait]
impl waft_plugin::Plugin for DummyPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        vec![Entity::new(
            self.urn.clone(),
            self.urn.entity_type(),
            &json!({}),
        )]
    }

    async fn handle_action(
        &self,
        _urn: Urn,
        action: String,
        _params: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        if action == "ping" {
            Ok(json!({"pong": true}))
        } else {
            anyhow::bail!("unknown action {action}")
        }
    }

    fn can_stop(&self) -> bool {
        false
    }
}

fn entry(name: &'static str, entity_type: &'static str) -> BundlePluginEntry {
    BundlePluginEntry {
        manifest: BundlePluginManifestEntry {
            name: name.to_string(),
            entity_types: vec![entity_type.to_string()],
            description: name.to_string(),
            exclusive_actions: vec![],
        },
        build: Box::new(move |_notifier| {
            let urn = Urn::parse(&format!("{name}/{entity_type}/default")).expect("valid test URN");
            Box::pin(async move { Ok(Box::new(DummyPlugin { urn }) as Box<dyn Plugin>) })
        }),
    }
}

fn frame<T: for<'de> serde::de::Deserialize<'de>>(stream: &mut UnixStream) -> Option<T> {
    read_framed(stream).ok().flatten()
}

fn send<T: serde::Serialize>(stream: &mut UnixStream, msg: &T) {
    write_framed(stream, msg).expect("write frame");
}

/// Blocking read of the next frame from the plugin, or None on timeout.
macro_rules! expect_frame {
    ($stream:expr, $ty:ty, $timeout:expr) => {{
        let deadline = Instant::now() + $timeout;
        loop {
            $stream
                .set_read_timeout(Some(Duration::from_millis(100)))
                .expect("set read timeout");
            match frame::<$ty>(&mut $stream) {
                Some(msg) => break Some(msg),
                None => {
                    if Instant::now() >= deadline {
                        break None;
                    }
                }
            }
        }
    }};
}

/// Accept one plugin connection with timeout, read its Hello and answer
/// with a reply chosen from the plugin name.
fn accept_and_reply(
    listener: &std::os::unix::net::UnixListener,
    ack: impl Fn(&str) -> bool,
) -> (String, UnixStream) {
    listener.set_nonblocking(true).expect("set nonblocking");
    let deadline = Instant::now() + Duration::from_secs(15);
    let (mut stream, _) = loop {
        match listener.accept() {
            Ok(pair) => break pair,
            Err(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("accept failed: {e}"),
        }
    };
    stream.set_nonblocking(false).expect("set blocking");
    let hello = expect_frame!(stream, HandshakeMessage, Duration::from_secs(10))
        .expect("plugin sent no Hello");
    let name = match hello {
        HandshakeMessage::Hello(hello) => hello.plugin_name.expect("plugin hello has name"),
        other => panic!("expected Hello, got {other:?}"),
    };
    let ack = ack(&name);
    if ack {
        send(&mut stream, &HandshakeMessage::HelloAck(waft_protocol::handshake::HelloAck {
            negotiated_version: 2,
            capabilities: vec!["handshake".to_string()],
        }));
    } else {
        send(
            &mut stream,
            &HandshakeMessage::HelloError(waft_protocol::handshake::HelloError {
                error: waft_protocol::error::ProtocolError {
                    code: "rejected".to_string(),
                    message: "rejected by test".to_string(),
                    scope: waft_protocol::error::ProtocolErrorScope::Handshake,
                    retryable: true,
                    details: None,
                },
            }),
        );
    }
    (name, stream)
}

#[allow(unsafe_code)] // env override is the documented daemon-socket hook
#[test]
fn supervisor_reconnects_failed_identity_and_spares_sibling() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sock_path = dir.path().join("daemon.sock");
    let listener =
        std::os::unix::net::UnixListener::bind(&sock_path).expect("bind fake daemon socket");

    // SAFETY: single-threaded test process; the env override is the
    // documented daemon-socket hook used by every e2e harness.
    unsafe { std::env::set_var("WAFT_DAEMON_SOCKET", &sock_path) };

    let bundle = BundleRunner::new("test", "test bundle")
        .push(entry("stable", "stable-thing"))
        .push(entry("flaky", "flaky-thing"));

    let bundle_thread = std::thread::spawn(move || bundle.run().expect("bundle run failed"));

    // Both identities connect (order is nondeterministic — supervisors
    // start concurrently); flaky's first handshake is rejected.
    let mut flaky_rejected: Option<UnixStream> = None;
    let mut stable_conn: Option<UnixStream> = None;
    while stable_conn.is_none() || flaky_rejected.is_none() {
        let (name, stream) = accept_and_reply(&listener, |name| {
            // The flaky identity's FIRST handshake is rejected; anything
            // else gets a normal ack.
            name != "flaky" || flaky_rejected.is_some()
        });
        if name == "flaky" && flaky_rejected.is_none() {
            flaky_rejected = Some(stream);
        } else if name == "stable" && stable_conn.is_none() {
            stable_conn = Some(stream);
        } else {
            panic!("unexpected identity connected: {name}");
        }
    }
    let mut stable_conn = stable_conn.expect("stable connected");
    drop(flaky_rejected); // rejected runtime tears the connection down

    // Supervisor rebuilds flaky after the 1 s base backoff.
    let (name_c, mut flaky_conn) = accept_and_reply(&listener, |_| true);
    assert_eq!(name_c, "flaky", "supervisor must reconnect the failed identity");

    // Initial publication arrives on the reconnected identity.
    let entity =
        expect_frame!(flaky_conn, PluginMessage, Duration::from_secs(5))
            .expect("flaky did not publish after reconnect");
    match entity {
        PluginMessage::EntityUpdated { urn, .. } => {
            assert_eq!(urn.as_str(), "flaky/flaky-thing/default");
        }
        other => panic!("expected EntityUpdated, got {other:?}"),
    }

    // Initial publication on the untouched sibling too.
    let entity =
        expect_frame!(stable_conn, PluginMessage, Duration::from_secs(5))
            .expect("stable did not publish");
    match entity {
        PluginMessage::EntityUpdated { urn, .. } => {
            assert_eq!(urn.as_str(), "stable/stable-thing/default");
        }
        other => panic!("expected EntityUpdated, got {other:?}"),
    }

    // The sibling still handles actions over its ORIGINAL connection.
    let action_id = Uuid::new_v4();
    send(
        &mut stable_conn,
        &PluginCommand::TriggerAction {
            urn: Urn::parse("stable/stable-thing/default").expect("valid URN"),
            action: "ping".to_string(),
            action_id,
            params: json!({}),
        },
    );
    let reply = expect_frame!(stable_conn, PluginMessage, Duration::from_secs(5))
        .expect("stable did not answer the action");
    match reply {
        PluginMessage::ActionSuccess { action_id: id, .. } => assert_eq!(id, action_id),
        other => panic!("expected ActionSuccess, got {other:?}"),
    }

    // And the REBUILT flaky identity handles actions as well.
    let action_id = Uuid::new_v4();
    send(
        &mut flaky_conn,
        &PluginCommand::TriggerAction {
            urn: Urn::parse("flaky/flaky-thing/default").expect("valid URN"),
            action: "ping".to_string(),
            action_id,
            params: json!({}),
        },
    );
    let reply = expect_frame!(flaky_conn, PluginMessage, Duration::from_secs(5))
        .expect("flaky did not answer the action after rebuild");
    match reply {
        PluginMessage::ActionSuccess { action_id: id, .. } => assert_eq!(id, action_id),
        other => panic!("expected ActionSuccess, got {other:?}"),
    }

    // Daemon goes away: clean EOF ends both supervisors, run() returns.
    drop(listener);
    drop(stable_conn);
    drop(flaky_conn);
    bundle_thread
        .join()
        .expect("bundle thread must exit cleanly");

    unsafe { std::env::remove_var("WAFT_DAEMON_SOCKET") };
}
