//! Cross-crate delivery, runtime and ownership histories. Socket reads and
//! SDK callbacks are bounded; no session services or background daemons.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use waft_client::EntityStore;
use waft_plugin::{Entity, EntityNotifier, Plugin};

fn urn() -> Urn {
    Urn::new(NAME, TYPE, "one")
}
fn publish(version: u64) -> PluginMessage {
    PluginMessage::EntityUpdated {
        urn: urn(),
        entity_type: None,
        data: json!(version),
    }
}
fn subscribe() -> AppMessage {
    AppMessage::Subscribe {
        entity_type: TYPE.into(),
    }
}
fn status() -> AppMessage {
    AppMessage::Status {
        entity_type: TYPE.into(),
    }
}
fn trigger(id: Uuid, item: &str) -> AppMessage {
    AppMessage::TriggerAction {
        urn: Urn::new(NAME, TYPE, item),
        action: "set".into(),
        action_id: id,
        params: json!({}),
        timeout_ms: Some(0),
    }
}

async fn delivery(name: &str, derived: bool, steps: &[&str]) {
    let (mut d, mut app, mut client) = fixture();
    let (plugin, _rx) = connect(&mut d);
    let store = EntityStore::new();
    store.subscribe_type(TYPE, || {});
    let mut trace = Trace::new(name);
    for input in std::iter::once("init").chain(steps.iter().copied()) {
        let mut frames = 0;
        let (action, args) = match input {
            "init" => (input, json!([])),
            "attach" => {
                if !d.connections.contains_key(&app) {
                    (app, client) = add_app(&mut d);
                }
                if derived {
                    d.connections
                        .get_mut(&app)
                        .expect("connection")
                        .protocol
                        .capabilities
                        .insert(CAP_DERIVED_ENTITY_TYPE.into());
                }
                for entity_type in store.subscribed_types() {
                    d.handle_app_message(
                        app,
                        AppMessage::Subscribe {
                            entity_type: entity_type.clone(),
                        },
                    )
                    .await
                    .expect("resubscribe");
                    d.handle_app_message(app, AppMessage::Status { entity_type })
                        .await
                        .expect("snapshot");
                    loop {
                        let msg = receive(&mut client).await;
                        let done = matches!(&msg,AppNotification::StatusComplete{entity_type} if entity_type == TYPE);
                        store.handle_notification(msg);
                        if done {
                            break;
                        }
                    }
                }
                (input, json!([]))
            }
            "detach" => {
                d.remove_connection(app).await;
                store.handle_disconnect();
                (input, json!([]))
            }
            "one" | "two" => {
                let version = if input == "one" { 1 } else { 2 };
                d.handle_plugin_message(plugin, publish(version))
                    .await
                    .expect("publish");
                frames = usize::from(d.app_registry.has_subscribers(TYPE));
                ("publish", json!([version]))
            }
            "remove" => {
                d.handle_plugin_message(
                    plugin,
                    PluginMessage::EntityRemoved {
                        urn: urn(),
                        entity_type: None,
                    },
                )
                .await
                .expect("remove");
                frames = usize::from(d.app_registry.has_subscribers(TYPE));
                (input, json!([]))
            }
            "crash" => {
                d.remove_connection(plugin).await;
                frames = 1;
                (input, json!([]))
            }
            "snapshot_then_update" => {
                d.handle_app_message(app, status()).await.expect("status");
                d.handle_plugin_message(plugin, publish(2))
                    .await
                    .expect("live");
                frames = 3;
                (input, json!([]))
            }
            _ => panic!("unknown delivery action"),
        };
        for index in 0..frames {
            let msg = receive(&mut client).await;
            if let AppNotification::EntityUpdated { entity_type, .. } = &msg {
                assert_eq!(entity_type.as_deref(), (!derived).then_some(TYPE));
            }
            if frames == 3 {
                match (&msg, index) {
                    (AppNotification::EntityUpdated { data, .. }, 0) => assert_eq!(data, &json!(1)),
                    (AppNotification::StatusComplete { entity_type }, 1) => {
                        assert_eq!(entity_type, TYPE);
                    }
                    (AppNotification::EntityUpdated { data, .. }, 2) => assert_eq!(data, &json!(2)),
                    _ => panic!("out of order: {msg:?}"),
                }
            }
            store.handle_notification(msg);
        }
        let cached = d
            .entity_cache
            .get(urn().as_str())
            .map_or(0, |v| v.data.as_u64().expect("version"));
        let shown = store.get_entity_typed::<u64>(&urn()).unwrap_or_default();
        let subscribed = d.app_registry.subscribers(TYPE).contains(&app);
        trace.record(
            action,
            args,
            json!({"subscribed":subscribed,"cached":cached,"shown":shown}),
        );
        if subscribed {
            assert_eq!(shown, cached);
        }
        if input == "attach" {
            assert!(subscribed);
        }
    }
}

#[tokio::test]
async fn fresh_connection_restores_subscriptions_and_missed_update() {
    delivery(
        "delivery_reconnect",
        true,
        &["attach", "one", "detach", "two", "attach"],
    )
    .await;
}

#[tokio::test]
async fn empty_reconnect_snapshot_then_stale_removes_live_value() {
    delivery(
        "delivery_stale",
        false,
        &[
            "attach", "one", "detach", "remove", "attach", "two", "crash",
        ],
    )
    .await;
}

#[tokio::test]
async fn snapshot_boundary_precedes_live_update_in_both_protocols() {
    for (name, derived) in [("delivery_legacy", false), ("delivery_derived", true)] {
        delivery(name, derived, &["attach", "one", "snapshot_then_update"]).await;
    }
}

#[tokio::test]
async fn leaving_client_cancels_only_its_own_action() {
    let (mut d, first, _first_client) = fixture();
    let (second, mut client) = add_app(&mut d);
    let apps = [first, second];
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    for app in apps {
        d.handle_app_message(app, subscribe())
            .await
            .expect("subscribe");
    }
    let (plugin, mut commands) = connect(&mut d);
    let mut trace = Trace::new("owners_pair");
    let mut replies = Vec::new();
    let mut cancelled = Vec::new();
    for (step, i) in [
        ("init", 0),
        ("trigger", 0),
        ("trigger", 1),
        ("disconnect", 0),
        ("finish", 1),
    ] {
        match step {
            "init" => (),
            "trigger" => {
                d.handle_app_message(apps[i], trigger(ids[i], &i.to_string()))
                    .await
                    .expect("submit");
                assert!(
                    matches!(commands.try_recv(),Ok(PluginCommand::TriggerAction{action_id,..}) if action_id==ids[i])
                );
            }
            "disconnect" => {
                d.remove_connection(apps[i]).await;
                assert!(matches!(
                    commands.try_recv(),
                    Ok(PluginCommand::SubscriberCountChanged { count: 1, .. })
                ));
                let PluginCommand::CancelAction { action_id } =
                    commands.try_recv().expect("cancel")
                else {
                    panic!("missing cancellation")
                };
                cancelled.push(
                    ids.iter()
                        .position(|id| *id == action_id)
                        .expect("known ID"),
                );
                assert!(commands.is_empty());
            }
            "finish" => {
                d.handle_plugin_message(
                    plugin,
                    PluginMessage::ActionSuccess {
                        action_id: ids[i],
                        data: None,
                    },
                )
                .await
                .expect("reply");
                let AppNotification::ActionSuccess { action_id, .. } = receive(&mut client).await
                else {
                    panic!("missing reply")
                };
                replies.push(
                    ids.iter()
                        .position(|id| *id == action_id)
                        .expect("known reply"),
                );
            }
            _ => unreachable!(),
        }
        let pending: Vec<_> = d
            .action_tracker
            .actions_for_connection(plugin)
            .iter()
            .map(|p| {
                ids.iter()
                    .position(|id| *id == p.action_id)
                    .expect("known pending")
            })
            .collect();
        let subscribed: Vec<_> = (0..2)
            .filter(|&j| d.app_registry.subscribers(TYPE).contains(&apps[j]))
            .collect();
        let args = if step == "init" {
            json!([])
        } else {
            json!([i])
        };
        trace.record(step,args,json!({"pending":pending,"cancelled":cancelled,"replies":replies,"subscribed":subscribed}));
    }
    assert_eq!(cancelled, [0]);
    assert_eq!(replies, [1]);
}

struct BlockingPlugin {
    visible: Arc<AtomicBool>,
    callbacks: mpsc::Sender<&'static str>,
}

#[async_trait::async_trait]
impl Plugin for BlockingPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        if self.visible.load(Ordering::SeqCst) {
            vec![Entity::new(urn(), TYPE, &json!(1))]
        } else {
            vec![]
        }
    }
    async fn handle_action(&self, _: Urn, _: String, _: Value) -> anyhow::Result<Value> {
        self.callbacks.try_send("started").expect("start");
        std::future::pending().await
    }
    async fn handle_action_cancelled(&self, _: &Urn, _: &str, _: &Value) {
        self.callbacks.try_send("cancelled").expect("cancel");
    }
}

async fn runtime(name: &str, inputs: &[&str]) {
    let (tx, mut callbacks) = mpsc::channel(4);
    let (built, mut notifiers) = mpsc::channel(4);
    let visible = Arc::new(AtomicBool::new(true));
    let flag = visible.clone();
    let entry = waft_plugin_basics::BuiltinEntry {
        name: NAME.into(),
        entity_types: vec![TYPE.into()],
        description: NAME.into(),
        exclusive_actions: vec!["set".into()],
        build: Arc::new(move |notifier: EntityNotifier| {
            built.try_send(notifier).expect("notifier");
            let plugin = BlockingPlugin {
                visible: flag.clone(),
                callbacks: tx.clone(),
            };
            Box::pin(async move { Ok(Box::new(plugin) as Box<dyn Plugin>) })
        }),
    };
    let mut cache = PluginDiscoveryCache::test_provider(NAME, &[], &[]);
    cache.retain_plugins(|_| false);
    let (mut d, app, mut client) = with_providers(cache, vec![entry]);
    let mut trace = Trace::new(name);
    let id = Uuid::new_v4();
    let mut notifier = None;
    let mut cancelled = false;
    let mut shown = false;
    for action in std::iter::once("init").chain(inputs.iter().copied()) {
        match action {
            "init" | "demand" => d
                .handle_app_message(app, subscribe())
                .await
                .expect("subscribe"),
            "start" => {
                d.handle_app_message(app, trigger(id, "one"))
                    .await
                    .expect("submit");
                assert_eq!(callbacks.recv().await, Some("started"));
            }
            "expire" => {
                d.handle_timeouts().await;
                cancelled = callbacks.recv().await == Some("cancelled");
                assert!(
                    matches!(receive(&mut client).await, AppNotification::ActionError{action_id,..} if action_id==id)
                );
            }
            "withdraw" | "restore" => {
                visible.store(action == "restore", Ordering::SeqCst);
                let signal: &EntityNotifier = notifier.as_ref().expect("running");
                signal.notify();
            }
            "fail" => {
                // Inject the supervisor exit at the event boundary. The real
                // monitor of the removed connection may still finish later.
                let old = d
                    .plugin_registry
                    .connection_for_plugin(NAME)
                    .expect("provider");
                d.handle_hosted_exited(NAME, old, Duration::ZERO, Some("fixture".into()))
                    .await;
                assert!(matches!(
                    receive(&mut client).await,
                    AppNotification::EntityStale { .. }
                ));
                shown = false;
            }
            "due" => {
                *d.pending_hosted_restarts.get_mut(NAME).expect("scheduled") =
                    tokio::time::Instant::now();
                d.handle_hosted_restarts();
            }
            _ => panic!("unknown runtime input"),
        }
        if matches!(action, "init" | "due") {
            notifier = notifiers.recv().await;
        }
        if matches!(action, "init" | "due" | "withdraw" | "restore") {
            loop {
                let event = d.event_rx.recv().await.expect("runtime event");
                let published = matches!(&event, Event::Message(..));
                d.process_event(event).await;
                if published {
                    break;
                }
            }
            shown = match receive(&mut client).await {
                AppNotification::EntityUpdated { urn: u, .. } if u == urn() => true,
                AppNotification::EntityRemoved { urn: u, .. } if u == urn() => false,
                other => panic!("unexpected {other:?}"),
            };
        }
        let running = d.plugin_registry.connection_for_plugin(NAME).is_some();
        let waiting = d.pending_hosted_restarts.contains_key(NAME);
        let pending = !d.action_tracker.actions_for_connection(app).is_empty();
        trace.record(action,json!([]),json!({"running":running,"waiting":waiting,"pending":pending,"cancelled":cancelled,"shown":shown}));
        assert_ne!(running, waiting, "backoff bypassed after {action}");
        assert_eq!(shown, d.entity_cache.contains_key(urn().as_str()));
        if action == "expire" {
            assert!(cancelled && !pending);
        }
    }
}

#[tokio::test]
async fn sdk_cancellation_reaches_running_handler() {
    timeout(
        Duration::from_secs(5),
        runtime("host_cancel", &["start", "expire"]),
    )
    .await
    .expect("runtime");
}

#[tokio::test]
async fn notifier_removes_and_republishes_during_action() {
    timeout(
        Duration::from_secs(5),
        runtime("host_publish", &["start", "withdraw", "restore", "expire"]),
    )
    .await
    .expect("runtime");
}

#[tokio::test]
async fn repeated_demand_respects_hosted_backoff() {
    timeout(
        Duration::from_secs(5),
        runtime("host_backoff", &["fail", "demand", "due"]),
    )
    .await
    .expect("runtime");
}
