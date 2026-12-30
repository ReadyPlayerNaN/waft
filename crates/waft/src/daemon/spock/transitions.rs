//! Model-selected teardown, snapshot and action-cleanup histories. Count
//! actual commands and read replies through ordered queue fences.
use super::*;

async fn teardown(name: &str, inputs: &[(&str, usize)]) {
    let (mut d, app, _client) = fixture();
    let (_plugin, mut commands) = connect(&mut d);
    let types = [TYPE, "other"];
    let mut trace = Trace::new(name);
    let mut probes = 0;
    for (action, k) in std::iter::once(("init", 0)).chain(inputs.iter().copied()) {
        let entity_type = types[k].into();
        let args = match action {
            "init" => json!([]),
            "disconnect" => {
                d.process_event(Event::Disconnected(app, None)).await;
                json!([])
            }
            "join" | "leave" => {
                let msg = if action == "join" {
                    AppMessage::Subscribe { entity_type }
                } else {
                    AppMessage::Unsubscribe { entity_type }
                };
                d.handle_app_message(app, msg).await.expect("subscription");
                json!([k])
            }
            _ => panic!("unknown teardown input"),
        };
        while let Ok(command) = commands.try_recv() {
            match command {
                PluginCommand::CanStop => probes += 1,
                PluginCommand::SubscriberCountChanged { entity_type, count } => {
                    assert_eq!(count, d.app_registry.subscriber_count(&entity_type));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        let active: Vec<_> = (0..types.len())
            .filter(|&i| d.app_registry.has_subscribers(types[i]))
            .collect();
        trace.record(action, args, json!({"active": active, "connected": d.connections.contains_key(&app), "probes": probes}));
        assert!(active.is_empty() || probes == 0);
    }
    assert_eq!(probes, 1);
}

#[tokio::test]
async fn duplicate_unsubscribe_does_not_repeat_probe() {
    teardown("teardown_leave", &[("join", 0), ("leave", 0), ("leave", 0)]).await;
    teardown(
        "teardown_after_leave",
        &[("join", 0), ("leave", 0), ("disconnect", 0)],
    )
    .await;
}

#[tokio::test]
async fn late_reader_disconnect_is_idempotent() {
    teardown(
        "teardown_reader",
        &[("join", 0), ("disconnect", 0), ("disconnect", 0)],
    )
    .await;
}

#[tokio::test]
async fn remaining_type_protects_provider_until_disconnect() {
    teardown(
        "teardown_types",
        &[("join", 0), ("join", 1), ("leave", 0), ("disconnect", 0)],
    )
    .await;
}

async fn snapshot(name: &str, inputs: &[&str]) {
    let (mut d, app, mut client) = fixture();
    let (plugin, _commands) = connect(&mut d);
    d.connections
        .get_mut(&app)
        .expect("app")
        .protocol
        .capabilities
        .insert(CAP_DERIVED_ENTITY_TYPE.into());
    let urn = Urn::new(NAME, TYPE, "one");
    let mut trace = Trace::new(name);
    let mut running_report = false;
    let mut reply = 0;
    for input in std::iter::once("init").chain(inputs.iter().copied()) {
        let (action, args) = match input {
            "init" | "inspect" => (input, json!([])),
            "one" | "two" => {
                let version = if input == "one" { 1 } else { 2 };
                d.handle_plugin_message(
                    plugin,
                    PluginMessage::EntityUpdated {
                        urn: urn.clone(),
                        entity_type: None,
                        data: json!(version),
                    },
                )
                .await
                .expect("publish");
                ("publish", json!([version]))
            }
            "remove" => {
                d.handle_plugin_message(
                    plugin,
                    PluginMessage::EntityRemoved {
                        urn: urn.clone(),
                        entity_type: None,
                    },
                )
                .await
                .expect("remove");
                (input, json!([]))
            }
            "crash" => {
                d.remove_connection(plugin).await;
                (input, json!([]))
            }
            _ => panic!("unknown snapshot input"),
        };
        let meta = action == "inspect";
        let ty = if meta {
            plugin_entity::ENTITY_TYPE
        } else {
            TYPE
        };
        d.handle_app_message(
            app,
            AppMessage::Status {
                entity_type: ty.into(),
            },
        )
        .await
        .expect("status");
        let mut item = None;
        loop {
            match receive(&mut client).await {
                AppNotification::StatusComplete { entity_type } => {
                    assert_eq!(entity_type, ty);
                    break;
                }
                AppNotification::EntityUpdated {
                    urn: u,
                    entity_type,
                    data,
                } => {
                    assert!(entity_type.is_none());
                    assert_eq!(
                        u,
                        if meta {
                            Urn::new("waft", ty, NAME)
                        } else {
                            urn.clone()
                        }
                    );
                    assert!(item.replace(data).is_none(), "duplicate snapshot entry");
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        if meta {
            running_report = item.is_some_and(|data| {
                serde_json::from_value::<PluginStatus>(data)
                    .expect("plugin status")
                    .state
                    == PluginState::Running
            });
        } else {
            reply = item.map_or(0, |v| v.as_u64().expect("reply version"));
        }
        let cached = d
            .entity_cache
            .get(urn.as_str())
            .map_or(0, |c| c.data.as_u64().expect("cache version"));
        trace.record(action,args,json!({"connected":d.connections.contains_key(&plugin),"cached":cached,"reply":reply,"running_report":running_report}));
        assert_eq!(reply, cached);
        if meta {
            assert!(running_report, "missing current plugin state");
        }
        if matches!(action, "remove" | "crash") {
            assert_eq!(reply, 0);
        }
        assert!(!d.app_registry.has_subscribers(ty));
    }
}

#[tokio::test]
async fn plugin_status_without_subscription() {
    snapshot("snapshot_meta", &["inspect", "crash"]).await;
}

#[tokio::test]
async fn latest_version_then_removal() {
    snapshot("snapshot_latest", &["one", "two", "remove", "crash"]).await;
}

#[tokio::test]
async fn crash_does_not_replay_stale_snapshot() {
    snapshot("snapshot_crash", &["one", "crash"]).await;
}

async fn cleanup(name: &str, inputs: &[&str]) {
    let (mut d, app, mut client) = fixture();
    let (mut plugin, mut commands) = connect(&mut d);
    let id = Uuid::new_v4();
    let replacement = Uuid::new_v4();
    let mut trace = Trace::new(name);
    let mut cancelled = 0;
    let mut errors = 0;
    let mut channel_closed = false;
    for action in std::iter::once("init").chain(inputs.iter().copied()) {
        match action {
            "init" => (),
            "start" | "send_failure" | "retry" => {
                if action == "send_failure" {
                    commands.close();
                    channel_closed = true;
                }
                if action == "retry" && (channel_closed || !d.connections.contains_key(&plugin)) {
                    d.remove_connection(plugin).await;
                    (plugin, commands) = connect(&mut d);
                }
                let action_id = if action == "retry" { replacement } else { id };
                d.handle_app_message(
                    app,
                    AppMessage::TriggerAction {
                        urn: Urn::new(NAME, TYPE, "one"),
                        action: "set".into(),
                        action_id,
                        params: json!({}),
                        timeout_ms: Some(0),
                    },
                )
                .await
                .expect("submit");
                if action != "send_failure" {
                    assert!(
                        matches!(commands.try_recv(), Ok(PluginCommand::TriggerAction {action_id: actual, ..}) if actual == action_id)
                    );
                }
            }
            "expire" => d.handle_timeouts().await,
            "late_success" => d
                .handle_plugin_message(
                    plugin,
                    PluginMessage::ActionSuccess {
                        action_id: id,
                        data: None,
                    },
                )
                .await
                .expect("late result"),
            "lose_app" => d.remove_connection(app).await,
            "lose_plugin" => d.remove_connection(plugin).await,
            _ => panic!("unknown cleanup input"),
        }
        while let Ok(command) = commands.try_recv() {
            match command {
                PluginCommand::CancelAction { action_id } if action_id == id => cancelled += 1,
                PluginCommand::CanStop => (),
                other => panic!("unexpected {other:?}"),
            }
        }
        let caller = d.connections.contains_key(&app);
        if caller {
            // Action results use the control queue, so fence that same queue.
            d.send_app_control_notification(
                app,
                AppNotification::StatusComplete {
                    entity_type: TYPE.into(),
                },
            )
            .await
            .expect("control fence");
            loop {
                match receive(&mut client).await {
                    AppNotification::StatusComplete { .. } => break,
                    AppNotification::ActionError { action_id, .. } if action_id == id => {
                        errors += 1;
                    }
                    other => panic!("unexpected result {other:?}"),
                }
            }
        }
        let pending = d.action_tracker.actions_for_connection(app);
        trace.record(
            action,
            json!([]),
            json!({
                "pending":pending.iter().any(|a| a.action_id == id),
                "replacement":pending.iter().any(|a| a.action_id == replacement),
                "caller":caller,"provider":d.connections.contains_key(&plugin),
                "cancelled":cancelled,"errors":errors,
            }),
        );
        if matches!(action, "lose_app" | "expire") {
            assert_eq!(cancelled, 1);
        }
        if matches!(action, "lose_plugin" | "expire" | "send_failure") {
            assert_eq!(errors, 1);
        }
        if !matches!(action, "start" | "retry") {
            assert!(pending.is_empty());
        }
    }
}

#[tokio::test]
async fn hosted_timeout_cancels_and_ignores_late_completion() {
    cleanup(
        "cleanup_timeout",
        &["start", "expire", "late_success", "retry"],
    )
    .await;
}

#[tokio::test]
async fn hosted_caller_exit_cancels_work() {
    cleanup("cleanup_caller", &["start", "lose_app"]).await;
}

#[tokio::test]
async fn provider_exit_releases_exclusive_pair() {
    cleanup("cleanup_provider", &["start", "lose_plugin", "retry"]).await;
}

#[tokio::test]
async fn failed_forward_releases_exclusive_pair() {
    cleanup("cleanup_send", &["send_failure", "retry"]).await;
}
