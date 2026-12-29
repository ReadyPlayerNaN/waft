//! Replay the input witnesses from spec/ against the daemon handlers. Only
//! observed state is exported; Cargo tests don't require the Spock CLI.
use super::*;
use serde_json::{Value, json};
use std::io::Write;
use tokio::net::UnixStream;
use tokio::time::{Duration, timeout};

const NAME: &str = "fixture";
const TYPE: &str = "item";

struct Trace(Option<std::fs::File>);

impl Trace {
    fn new(name: &str) -> Self {
        Self(std::env::var_os("SPOCK_TRACE_DIR").map(|dir| {
            std::fs::File::create(Path::new(&dir).join(format!("{name}.ndjson"))).expect("trace")
        }))
    }

    fn record(&mut self, action: &str, args: Value, state: Value) {
        if let Some(file) = &mut self.0 {
            let mut line = json!({"state":state});
            if action != "init" {
                line["action"] = json!(action);
                line["args"] = args;
            }
            writeln!(file, "{line}").expect("write observation");
        }
    }
}

fn fixture() -> (WaftDaemon, Uuid, UnixStream) {
    let dir = tempfile::tempdir().expect("test directory");
    let cache = PluginDiscoveryCache::test_provider(NAME, &[TYPE, "other"], &["mode:set", "set"]);
    let mut daemon =
        WaftDaemon::with_cache(&dir.path().join("test.sock"), vec![], cache).expect("daemon");
    let (server, client) = UnixStream::pair().expect("socket pair");
    let (mut conn, _reader) = Connection::new(server);
    let id = conn.id;
    conn.kind = ClientKind::App {
        subscriptions: HashSet::new(),
        in_flight_status: HashSet::new(),
    };
    daemon.connections.insert(id, conn);
    (daemon, id, client)
}

fn connect(daemon: &mut WaftDaemon) -> (Uuid, mpsc::Receiver<PluginCommand>) {
    let id = Uuid::new_v4();
    let (tx, rx) = mpsc::channel(16);
    let kind = ClientKind::Plugin { name: NAME.into() };
    daemon
        .connections
        .insert(id, Connection::in_process(id, kind, tx));
    daemon.plugin_registry.register(NAME.into(), id);
    (id, rx)
}

async fn receive(client: &mut UnixStream) -> AppNotification {
    timeout(Duration::from_secs(2), tests::read_notification(client))
        .await
        .expect("daemon reply")
}

async fn shutdown(name: &str, published: bool) {
    let (mut d, app, _client) = fixture();
    let (plugin, mut commands) = connect(&mut d);
    if published {
        d.handle_plugin_message(
            plugin,
            PluginMessage::EntityUpdated {
                urn: Urn::new(NAME, TYPE, "one"),
                entity_type: None,
                data: json!({}),
            },
        )
        .await
        .expect("publish");
    }
    let mut trace = Trace::new(name);
    let snapshot = |d: &WaftDaemon, asked: bool| {
        let subscribers: Vec<_> = d
            .app_registry
            .subscribers(TYPE)
            .iter()
            .map(|id| {
                assert_eq!(*id, app);
                "alice"
            })
            .collect();
        json!({
            "subscribers": subscribers,
            "running": d.connections.contains_key(&plugin),
            "asked": asked,
            "retry": d.pending_can_stops.contains_key(NAME),
        })
    };
    assert!(commands.is_empty());
    trace.record("init", json!([]), snapshot(&d, !commands.is_empty()));
    for (action, msg, count) in [
        (
            "subscribe",
            AppMessage::Subscribe {
                entity_type: TYPE.into(),
            },
            1,
        ),
        (
            "unsubscribe",
            AppMessage::Unsubscribe {
                entity_type: TYPE.into(),
            },
            0,
        ),
    ] {
        d.handle_app_message(app, msg).await.expect("subscription");
        assert_eq!(
            commands.try_recv().expect("count"),
            PluginCommand::SubscriberCountChanged {
                entity_type: TYPE.into(),
                count
            }
        );
        let asked = matches!(commands.try_recv(), Ok(PluginCommand::CanStop));
        trace.record(action, json!(["alice"]), snapshot(&d, asked));
        assert_eq!(asked, count == 0);
    }
    if published {
        d.handle_plugin_message(plugin, PluginMessage::StopResponse { can_stop: false })
            .await
            .expect("decline stop");
        trace.record("answer", json!([false]), snapshot(&d, !commands.is_empty()));
        // Make the scheduled retry due without sleeping for 30 seconds.
        d.pending_can_stops.get_mut(NAME).expect("retry").retry_at = tokio::time::Instant::now();
        d.handle_can_stop_retries().await;
        let asked = matches!(commands.try_recv(), Ok(PluginCommand::CanStop));
        trace.record("deadline", json!([]), snapshot(&d, asked));
        assert!(asked);
    }
    d.handle_plugin_message(plugin, PluginMessage::StopResponse { can_stop: true })
        .await
        .expect("stop");
    trace.record("answer", json!([true]), snapshot(&d, !commands.is_empty()));
    assert_eq!(d.compute_plugin_state(NAME), PluginState::Stopped);
}

#[tokio::test]
async fn last_unsubscribe_before_first_update() {
    shutdown("demand_empty", false).await;
}

#[tokio::test]
async fn last_unsubscribe_after_update_retries_declined_stop() {
    shutdown("demand_published", true).await;
}

async fn recovery(name: &str, inputs: &[&str], expected: &str) {
    let (mut d, app, mut client) = fixture();
    d.handle_app_message(
        app,
        AppMessage::Subscribe {
            entity_type: TYPE.into(),
        },
    )
    .await
    .expect("subscribe");
    let (mut plugin, mut commands) = connect(&mut d);
    let urn = Urn::new(NAME, TYPE, "one");
    let mut trace = Trace::new(name);
    let mut signal = "Absent";
    for action in std::iter::once("init").chain(inputs.iter().copied()) {
        match action {
            "init" => (),
            "publish" => d
                .handle_plugin_message(
                    plugin,
                    PluginMessage::EntityUpdated {
                        urn: urn.clone(),
                        entity_type: None,
                        data: json!({}),
                    },
                )
                .await
                .expect("publish"),
            "remove" => d
                .handle_plugin_message(
                    plugin,
                    PluginMessage::EntityRemoved {
                        urn: urn.clone(),
                        entity_type: None,
                    },
                )
                .await
                .expect("remove"),
            "crash" => d.remove_connection(plugin).await,
            "reconnect" => (plugin, commands) = connect(&mut d),
            _ => panic!("unknown input"),
        }
        // Fence the normal writer queue without requesting Status (which
        // would itself activate a provider on cache miss).
        d.send_app_notification(
            app,
            AppNotification::StatusComplete {
                entity_type: TYPE.into(),
            },
        )
        .await
        .expect("fence");
        let mut delivered = false;
        loop {
            let notification = receive(&mut client).await;
            if matches!(notification, AppNotification::StatusComplete { .. }) {
                break;
            }
            assert!(!delivered, "duplicate notification for {action}");
            delivered = true;
            signal = match notification {
                AppNotification::EntityUpdated { urn: u, .. } if u == urn => "Fresh",
                AppNotification::EntityRemoved { urn: u, .. } if u == urn => "Absent",
                AppNotification::EntityStale { urn: u, .. } if u == urn => "Stale",
                AppNotification::EntityOutdated { urn: u, .. } if u == urn => "Outdated",
                other => panic!("unexpected {other:?}"),
            };
        }
        let spawned = d.plugin_spawner.is_spawned(NAME);
        let failed = d.compute_plugin_state(NAME) == PluginState::Failed;
        let cached = d.entity_cache.contains_key(urn.as_str());
        trace.record(
            action,
            json!([]),
            json!({
                "crashes": d.crash_tracker.crash_count(NAME),
                "connected": d.plugin_registry.connection_for_plugin(NAME).is_some(),
                "spawned": spawned,
                "failed": failed,
                "cached": cached,
                "signal": signal,
            }),
        );
        assert_eq!(spawned, !failed, "spawn bookkeeping after {action}");
        assert_eq!(cached, signal == "Fresh");
        assert!(commands.try_recv().is_err());
    }
    assert_eq!(signal, expected);
}

#[tokio::test]
async fn crash_before_first_update_restarts_provider() {
    recovery("recovery_early", &["crash"], "Absent").await;
}

#[tokio::test]
async fn crash_after_update_restarts_provider() {
    recovery("recovery_published", &["publish", "crash"], "Stale").await;
}

#[tokio::test]
async fn fifth_crash_without_republication_escalates_stale_entity() {
    recovery(
        "recovery_escalate",
        &[
            "publish",
            "crash",
            "reconnect",
            "publish",
            "crash",
            "reconnect",
            "publish",
            "crash",
            "reconnect",
            "publish",
            "crash",
            "reconnect",
            "crash",
        ],
        "Outdated",
    )
    .await;
}

#[tokio::test]
async fn only_first_generation_publishes() {
    recovery(
        "recovery_once",
        &[
            "publish",
            "crash",
            "reconnect",
            "crash",
            "reconnect",
            "crash",
            "reconnect",
            "crash",
            "reconnect",
            "crash",
        ],
        "Outdated",
    )
    .await;
}

#[tokio::test]
async fn removal_clears_stale_entity() {
    recovery(
        "recovery_removed",
        &[
            "publish",
            "crash",
            "reconnect",
            "remove",
            "crash",
            "reconnect",
            "crash",
            "reconnect",
            "crash",
            "reconnect",
            "crash",
        ],
        "Absent",
    )
    .await;
}

async fn exclusive(name: &str, second_id: &str, second_action: &str) {
    let (mut d, app, mut client) = fixture();
    let (plugin, mut commands) = connect(&mut d);
    let mut trace = Trace::new(name);
    let pending = |d: &WaftDaemon| {
        let ids: Vec<_> = d
            .action_tracker
            .actions_for_connection(app)
            .iter()
            .map(|a| a.action_id.as_u128())
            .collect();
        json!({ "pending": ids })
    };
    trace.record("init", json!([]), pending(&d));
    for (id, item, action) in [
        (0, "one", "mode:set"),
        (2, second_id, second_action),
        (1, "one", "mode:set"),
    ] {
        let action_id = Uuid::from_u128(id);
        d.handle_app_message(
            app,
            AppMessage::TriggerAction {
                urn: Urn::new(NAME, TYPE, item),
                action: action.into(),
                action_id,
                params: json!({}),
                timeout_ms: Some(if id == 0 { 0 } else { 60000 }),
            },
        )
        .await
        .expect("submit");
        trace.record("submit", json!([id]), pending(&d));
        if id == 1 {
            assert!(commands.try_recv().is_err());
            assert!(
                matches!(receive(&mut client).await, AppNotification::ActionError { action_id: a, .. } if a == action_id)
            );
        } else {
            assert!(
                matches!(commands.try_recv(), Ok(PluginCommand::TriggerAction { action_id: a, .. }) if a == action_id)
            );
        }
    }
    d.handle_timeouts().await;
    trace.record("expire", json!([]), pending(&d));
    assert!(
        matches!(receive(&mut client).await, AppNotification::ActionError { action_id, .. } if action_id.is_nil())
    );
    d.handle_plugin_message(
        plugin,
        PluginMessage::ActionSuccess {
            action_id: Uuid::from_u128(2),
            data: None,
        },
    )
    .await
    .expect("finish");
    trace.record("finish", json!([2]), pending(&d));
    assert!(
        matches!(receive(&mut client).await, AppNotification::ActionSuccess { action_id, .. } if action_id.as_u128() == 2)
    );
    assert!(d.action_tracker.next_deadline().is_none());
}

#[tokio::test]
async fn independent_exclusive_pairs() {
    exclusive("actions_control", "two", "mode:set").await;
}

#[tokio::test]
async fn separators_in_exclusive_pairs() {
    exclusive("actions_collision", "one:mode", "set").await;
}
