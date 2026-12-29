//! Replay the input witnesses from spec/ against the daemon handlers. Only
//! observed state is exported; Cargo tests don't require the Spock CLI.
use super::*;
use serde_json::{Value, json};
use std::io::Write;
use tokio::net::UnixStream;
use tokio::time::{Duration, timeout};

mod transitions;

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
    let cache = PluginDiscoveryCache::test_provider(NAME, &[TYPE, "other"], &["mode:set", "set"]);
    with_providers(cache, vec![])
}

fn with_providers(
    cache: PluginDiscoveryCache,
    hosted: Vec<waft_plugin_basics::BuiltinEntry>,
) -> (WaftDaemon, Uuid, UnixStream) {
    let dir = tempfile::tempdir().expect("test directory");
    let mut daemon =
        WaftDaemon::with_cache(&dir.path().join("test.sock"), hosted, cache).expect("daemon");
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

async fn shutdown(name: &str, published: bool, inputs: &[&str]) {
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
    let mut asked = false;
    for &step in inputs {
        let (action, args) = match step {
            "subscribe" | "unsubscribe" => {
                let entity_type = TYPE.into();
                let msg = if step == "subscribe" {
                    AppMessage::Subscribe { entity_type }
                } else {
                    AppMessage::Unsubscribe { entity_type }
                };
                d.handle_app_message(app, msg).await.expect("subscription");
                assert_eq!(
                    commands.try_recv().expect("count"),
                    PluginCommand::SubscriberCountChanged {
                        entity_type: TYPE.into(),
                        count: usize::from(step == "subscribe"),
                    }
                );
                (step, json!(["alice"]))
            }
            "decline" | "accept" => {
                assert!(asked, "no CanStop to answer");
                let can_stop = step == "accept";
                d.handle_plugin_message(plugin, PluginMessage::StopResponse { can_stop })
                    .await
                    .expect("answer");
                asked = false;
                ("answer", json!([can_stop]))
            }
            "deadline" => {
                // Make the scheduled retry due without sleeping for 30 seconds.
                d.pending_can_stops.get_mut(NAME).expect("retry").retry_at =
                    tokio::time::Instant::now();
                d.handle_can_stop_retries().await;
                (step, json!([]))
            }
            _ => panic!("unknown demand input"),
        };
        if let Ok(command) = commands.try_recv() {
            assert_eq!(command, PluginCommand::CanStop);
            assert!(!asked, "duplicate stop probe");
            asked = true;
        }
        trace.record(action, args, snapshot(&d, asked));
        if step == "unsubscribe" || step == "deadline" {
            assert!(asked, "missing fresh stop probe after {step}");
        }
    }
    assert_eq!(d.compute_plugin_state(NAME), PluginState::Stopped);
}

#[tokio::test]
async fn last_unsubscribe_before_first_update() {
    shutdown(
        "demand_empty",
        false,
        &["subscribe", "unsubscribe", "accept"],
    )
    .await;
}

#[tokio::test]
async fn last_unsubscribe_after_update_retries_declined_stop() {
    shutdown(
        "demand_published",
        true,
        &["subscribe", "unsubscribe", "decline", "deadline", "accept"],
    )
    .await;
}

#[tokio::test]
async fn demand_returns_before_stop_reply() {
    shutdown(
        "demand_before",
        false,
        &[
            "subscribe",
            "unsubscribe",
            "subscribe",
            "decline",
            "unsubscribe",
            "accept",
        ],
    )
    .await;
}

#[tokio::test]
async fn demand_returns_after_stop_reply() {
    shutdown(
        "demand_after",
        false,
        &[
            "subscribe",
            "unsubscribe",
            "decline",
            "subscribe",
            "unsubscribe",
            "accept",
        ],
    )
    .await;
}

struct CountObserver(mpsc::Sender<usize>);

#[async_trait::async_trait]
impl waft_plugin::Plugin for CountObserver {
    fn get_entities(&self) -> Vec<waft_plugin::Entity> {
        vec![]
    }
    async fn handle_action(&self, _: Urn, _: String, _: Value) -> anyhow::Result<Value> {
        unreachable!("no actions")
    }
    async fn handle_subscriber_count_changed(&self, ty: String, count: usize) {
        assert_eq!(ty, TYPE);
        self.0.try_send(count).expect("observe demand");
    }
}

#[tokio::test]
async fn hosted_activation_notifies_provider_and_observer() {
    let (tx, mut counts) = mpsc::channel(4);
    let entry = waft_plugin_basics::BuiltinEntry {
        name: NAME.into(),
        entity_types: vec![TYPE.into()],
        description: NAME.into(),
        exclusive_actions: vec![],
        build: std::sync::Arc::new(move |_| {
            let observer = CountObserver(tx.clone());
            Box::pin(async move { Ok(Box::new(observer) as Box<dyn waft_plugin::Plugin>) })
        }),
    };
    let mut cache = PluginDiscoveryCache::test_provider(NAME, &[], &[]);
    cache.retain_plugins(|_| false);
    let (mut d, app, mut client) = with_providers(cache, vec![entry]);
    let mut trace = Trace::new("activation_hosted");
    let mut reported = None;
    let mut provider_count = None;
    for (action, msg) in [
        (
            "init",
            AppMessage::Subscribe {
                entity_type: plugin_entity::ENTITY_TYPE.into(),
            },
        ),
        (
            "subscribe",
            AppMessage::Subscribe {
                entity_type: TYPE.into(),
            },
        ),
        (
            "unsubscribe",
            AppMessage::Unsubscribe {
                entity_type: TYPE.into(),
            },
        ),
    ] {
        d.handle_app_message(app, msg).await.expect("subscription");
        d.send_app_notification(
            app,
            AppNotification::StatusComplete {
                entity_type: TYPE.into(),
            },
        )
        .await
        .expect("fence");
        loop {
            match receive(&mut client).await {
                AppNotification::StatusComplete { .. } => break,
                AppNotification::EntityUpdated { urn, data, .. } => {
                    assert_eq!(urn, Urn::new("waft", plugin_entity::ENTITY_TYPE, NAME));
                    reported = Some(
                        serde_json::from_value::<PluginStatus>(data)
                            .expect("status")
                            .state,
                    );
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        let connected = d.plugin_registry.connection_for_plugin(NAME).is_some();
        if connected && let Ok(Some(count)) = timeout(Duration::from_secs(2), counts.recv()).await {
            provider_count = Some(count);
        }
        let subscribers = d.app_registry.subscriber_count(TYPE);
        trace.record(
            action,
            json!([]),
            json!({
                "subscribers": subscribers, "connected": connected,
                "reported_running": reported == Some(PluginState::Running),
                "provider_count": provider_count.map_or(-1, |n| n as i64),
            }),
        );
        assert_eq!(
            reported,
            Some(if connected {
                PluginState::Running
            } else {
                PluginState::Available
            })
        );
        assert_eq!(provider_count, connected.then_some(subscribers));
    }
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
