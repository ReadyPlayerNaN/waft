//! Plugin runtime: connects to the waft daemon and manages the event loop.
//!
//! The runtime is the core of a plugin process. It connects to the daemon's
//! Unix socket as a client, sends entity updates, and handles incoming
//! commands (actions, stop requests).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncRead;
use tokio::net::UnixStream;
use tokio::sync::{Mutex, mpsc, watch};
use tokio::task::JoinSet;
use uuid::Uuid;
use waft_protocol::urn::Urn;
use waft_protocol::{
    CAP_ACTION_CANCELLATION, CAP_DERIVED_ENTITY_TYPE, CAP_HANDSHAKE, CAP_SCHEMA_METADATA,
    CAP_STATUS_COMPLETE, CAP_STRUCTURED_ERRORS, HandshakeMessage, Hello, PROTOCOL_VERSION,
    PluginCommand, PluginMessage, ProtocolError,
};

use crate::notifier::EntityNotifier;
use crate::plugin::Plugin;
use crate::transport::{read_framed, write_framed};

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;

/// Plugin runtime that connects to the waft daemon and runs the event loop.
struct ActiveAction {
    task: tokio::task::JoinHandle<()>,
    urn: Urn,
    action: String,
    params: serde_json::Value,
}

pub struct PluginRuntime<P: Plugin> {
    name: String,
    plugin: Arc<P>,
    notifier_rx: watch::Receiver<u64>,
}

impl<P: Plugin + 'static> PluginRuntime<P> {
    /// Create a new plugin runtime.
    ///
    /// Returns `(runtime, notifier)`. The plugin calls `notifier.notify()`
    /// whenever its state changes.
    pub fn new(name: impl Into<String>, plugin: P) -> (Self, EntityNotifier) {
        let (notifier, notifier_rx) = EntityNotifier::new();
        let runtime = Self {
            name: name.into(),
            plugin: Arc::new(plugin),
            notifier_rx,
        };
        (runtime, notifier)
    }

    /// Create a runtime from pre-built parts.
    ///
    /// Used by [`crate::runner::PluginRunner`] where the notifier is created
    /// before the plugin so background tasks can capture it.
    pub fn from_parts(
        name: impl Into<String>,
        plugin: P,
        notifier_rx: tokio::sync::watch::Receiver<u64>,
    ) -> Self {
        Self {
            name: name.into(),
            plugin: Arc::new(plugin),
            notifier_rx,
        }
    }

    /// Run the plugin: connect to the daemon and start the event loop.
    pub async fn run(self) -> anyhow::Result<()> {
        let socket_path = daemon_socket_path();
        log::info!(
            "[{}] connecting to daemon at {}",
            self.name,
            socket_path.display()
        );

        let stream = UnixStream::connect(&socket_path).await.map_err(|e| {
            log::error!(
                "[{}] failed to connect to daemon at {}: {e}",
                self.name,
                socket_path.display()
            );
            e
        })?;

        log::info!("[{}] connected to daemon", self.name);

        let (mut read_half, mut write_half) = stream.into_split();
        let hello = HandshakeMessage::Hello(Hello::plugin(
            self.name.clone(),
            format!("waft-{}-daemon", self.name),
            PROTOCOL_VERSION,
            vec![
                CAP_HANDSHAKE.to_string(),
                CAP_STRUCTURED_ERRORS.to_string(),
                CAP_DERIVED_ENTITY_TYPE.to_string(),
                CAP_STATUS_COMPLETE.to_string(),
                CAP_SCHEMA_METADATA.to_string(),
                CAP_ACTION_CANCELLATION.to_string(),
            ],
        ));
        write_framed(&mut write_half, &hello).await?;
        let negotiated = match read_framed::<_, HandshakeMessage>(&mut read_half).await? {
            Some(HandshakeMessage::HelloAck(ack)) => ack,
            Some(HandshakeMessage::HelloError(err)) => {
                anyhow::bail!("daemon handshake rejected plugin: {}", err.error.message)
            }
            Some(other) => anyhow::bail!("unexpected handshake response from daemon: {other:?}"),
            None => anyhow::bail!("daemon disconnected before handshake completed"),
        };
        let omit_entity_type = negotiated
            .capabilities
            .iter()
            .any(|cap| cap == CAP_DERIVED_ENTITY_TYPE);

        // Spawn background write task with mpsc channel
        let (write_tx, write_rx) = mpsc::channel::<PluginMessage>(64);
        let name_for_writer = self.name.clone();
        // JoinSet aborts owned pumps if run() exits or is cancelled.
        let mut background_tasks = JoinSet::new();
        background_tasks.spawn(write_loop(name_for_writer, write_half, write_rx));

        // Framed reads must survive notifier/action branches winning select!.
        let (command_tx, mut command_rx) = mpsc::channel(64);
        background_tasks.spawn(read_loop(self.name.clone(), read_half, command_tx));

        // Shared previous-entity state for diffing (used by both the main loop and handle_action).
        let previous: Arc<Mutex<HashMap<String, serde_json::Value>>> =
            Arc::new(Mutex::new(HashMap::new()));
        // Serialize the complete publication transaction. Without this, concurrent
        // actions can snapshot and overwrite `previous` out of order.
        let publication_lock = Arc::new(Mutex::new(()));
        // Keep abort handles for action tasks so daemon timeouts can cancel work
        // instead of leaving D-Bus/CLI futures and plugin locks alive.
        let mut action_tasks: HashMap<Uuid, ActiveAction> = HashMap::new();
        let (action_done_tx, mut action_done_rx) = mpsc::channel::<Uuid>(64);

        // Coalesce demand by entity type and apply it through one serial worker.
        // A slow start cannot finish after a newer stop has already completed.
        let (subscriber_tx, subscriber_rx) = watch::channel(HashMap::new());
        background_tasks.spawn(subscriber_count_loop(
            ActionContext {
                plugin: self.plugin.clone(),
                tx: write_tx.clone(),
                name: self.name.clone(),
                previous: previous.clone(),
                publication_lock: publication_lock.clone(),
                omit_entity_type,
            },
            subscriber_rx,
        ));

        // Send initial entities
        send_all_entities(
            &*self.plugin,
            &write_tx,
            &self.name,
            &previous,
            &publication_lock,
            omit_entity_type,
        )
        .await;

        // Event loop
        let mut notifier_rx = self.notifier_rx;

        loop {
            tokio::select! {
                // Entity notifier fired — re-send entities
                changed = notifier_rx.changed() => {
                    if changed.is_err() {
                        log::info!("[{}] notifier dropped, shutting down", self.name);
                        break;
                    }
                    send_all_entities(
                        &*self.plugin,
                        &write_tx,
                        &self.name,
                        &previous,
                        &publication_lock,
                        omit_entity_type,
                    ).await;
                }

                Some(action_id) = action_done_rx.recv() => {
                    action_tasks.remove(&action_id);
                }

                // Incoming command from daemon
                msg = command_rx.recv() => {
                    match msg.unwrap_or(Ok(None)) {
                        Ok(Some(cmd)) => {
                            match cmd {
                                PluginCommand::TriggerAction { urn, action, action_id, params } => {
                                    if action_tasks.contains_key(&action_id) {
                                        let _ = write_tx.send(PluginMessage::ActionError {
                                            action_id,
                                            error: "action already in progress".to_string(),
                                            error_details: Some(ProtocolError::action("action already in progress")),
                                        }).await;
                                        continue;
                                    }
                                    let active_urn = urn.clone();
                                    let active_action = action.clone();
                                    let active_params = params.clone();
                                    let ctx = ActionContext {
                                        plugin: self.plugin.clone(),
                                        tx: write_tx.clone(),
                                        name: self.name.clone(),
                                        previous: previous.clone(),
                                        publication_lock: publication_lock.clone(),
                                        omit_entity_type,
                                    };
                                    let done_tx = action_done_tx.clone();
                                    let task = tokio::spawn(async move {
                                        handle_action(ctx, urn, action, action_id, params).await;
                                        let _ = done_tx.send(action_id).await;
                                    });
                                    action_tasks.insert(
                                        action_id,
                                        ActiveAction {
                                            task,
                                            urn: active_urn,
                                            action: active_action,
                                            params: active_params,
                                        },
                                    );
                                }
                                PluginCommand::CancelAction { action_id } => {
                                    if let Some(active) = action_tasks.remove(&action_id) {
                                        // Stop the action first and join it. Cleanup must not race a
                                        // still-running handler that can publish a late success state.
                                        active.task.abort();
                                        if tokio::time::timeout(Duration::from_secs(1), active.task)
                                            .await
                                            .is_err()
                                        {
                                            log::warn!(
                                                "[{}] action task did not stop promptly for {action_id}",
                                                self.name
                                            );
                                        }
                                        let cleanup = self.plugin.handle_action_cancelled(
                                            &active.urn,
                                            &active.action,
                                            &active.params,
                                        );
                                        if tokio::time::timeout(Duration::from_secs(1), cleanup)
                                            .await
                                            .is_err()
                                        {
                                            log::warn!(
                                                "[{}] cancellation cleanup timed out for action {action_id}",
                                                self.name
                                            );
                                        }
                                        log::debug!("[{}] cancelled action {action_id}", self.name);
                                    }
                                }
                                PluginCommand::CanStop => {
                                    let can_stop = self.plugin.can_stop();
                                    if let Err(e) = write_tx.send(PluginMessage::StopResponse { can_stop }).await {
                                        log::warn!("[{}] failed to send StopResponse: {e}", self.name);
                                    }
                                }
                                PluginCommand::SubscriberCountChanged { entity_type, count } => {
                                    subscriber_tx.send_modify(|counts| {
                                        counts.insert(entity_type, count);
                                    });
                                }
                            }
                        }
                        Ok(None) => {
                            log::info!("[{}] daemon disconnected (EOF)", self.name);
                            break;
                        }
                        Err(e) => {
                            log::error!("[{}] read error: {e}", self.name);
                            break;
                        }
                    }
                }

            }
        }

        log::info!("[{}] runtime exiting", self.name);
        Ok(())
    }
}

/// Run a hosted plugin entirely inside the daemon process.
///
/// The same event loop as [`PluginRuntime::run`] minus the socket
/// transport: commands arrive over `cmd_rx`, outbound [`PluginMessage`]s
/// leave over `out_tx` (the daemon serializes them into its own event
/// queue and routes them exactly like socket-plugin messages). The loop
/// publishes an initial entity snapshot first, then reacts to the entity
/// notifier and daemon commands.
///
/// Exits cleanly when every sender of `cmd_rx` is dropped — the daemon
/// tears a hosted identity down by dropping its connection side. Panics
/// from plugin code propagate out of this future; the daemon's host
/// supervisor catches them and rebuilds the plugin.
pub async fn run_in_process(
    name: String,
    plugin: Box<dyn Plugin>,
    notifier_rx: watch::Receiver<u64>,
    mut cmd_rx: mpsc::Receiver<PluginCommand>,
    out_tx: mpsc::Sender<PluginMessage>,
) -> anyhow::Result<()> {
    let plugin = Arc::new(plugin);
    let previous: Arc<Mutex<HashMap<String, serde_json::Value>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let publication_lock = Arc::new(Mutex::new(()));
    let mut action_tasks: HashMap<Uuid, ActiveAction> = HashMap::new();
    let (action_done_tx, mut action_done_rx) = mpsc::channel::<Uuid>(64);
    let (subscriber_tx, subscriber_rx) = watch::channel(HashMap::new());

    // Self-terminating: subscriber_tx drops when this fn returns, which
    // ends the watch channel and the worker.
    tokio::spawn(subscriber_count_loop(
        ActionContext {
            plugin: plugin.clone(),
            tx: out_tx.clone(),
            name: name.clone(),
            previous: previous.clone(),
            publication_lock: publication_lock.clone(),
            omit_entity_type: false,
        },
        subscriber_rx,
    ));

    // Initial entity snapshot.
    send_all_entities(&*plugin, &out_tx, &name, &previous, &publication_lock, false).await;

    let mut notifier_rx = notifier_rx;
    loop {
        tokio::select! {
            changed = notifier_rx.changed() => {
                if changed.is_err() {
                    // The supervisor holds the notifier keepalive for the
                    // whole runtime lifetime, so this only fires during
                    // teardown.
                    break;
                }
                send_all_entities(
                    &*plugin,
                    &out_tx,
                    &name,
                    &previous,
                    &publication_lock,
                    false,
                )
                .await;
            }

            Some(action_id) = action_done_rx.recv() => {
                action_tasks.remove(&action_id);
            }

            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    log::info!("[{name}] command channel closed, hosted runtime exiting");
                    break;
                };
                match cmd {
                    PluginCommand::TriggerAction { urn, action, action_id, params } => {
                        if action_tasks.contains_key(&action_id) {
                            let _ = out_tx.send(PluginMessage::ActionError {
                                action_id,
                                error: "action already in progress".to_string(),
                                error_details: Some(ProtocolError::action("action already in progress")),
                            }).await;
                            continue;
                        }
                        let active_urn = urn.clone();
                        let active_action = action.clone();
                        let active_params = params.clone();
                        let ctx = ActionContext {
                            plugin: plugin.clone(),
                            tx: out_tx.clone(),
                            name: name.clone(),
                            previous: previous.clone(),
                            publication_lock: publication_lock.clone(),
                            omit_entity_type: false,
                        };
                        let done_tx = action_done_tx.clone();
                        let task = tokio::spawn(async move {
                            handle_action(ctx, urn, action, action_id, params).await;
                            let _ = done_tx.send(action_id).await;
                        });
                        action_tasks.insert(
                            action_id,
                            ActiveAction {
                                task,
                                urn: active_urn,
                                action: active_action,
                                params: active_params,
                            },
                        );
                    }
                    PluginCommand::CancelAction { action_id } => {
                        if let Some(active) = action_tasks.remove(&action_id) {
                            active.task.abort();
                            if tokio::time::timeout(Duration::from_secs(1), active.task)
                                .await
                                .is_err()
                            {
                                log::warn!(
                                    "[{name}] action task did not stop promptly for {action_id}"
                                );
                            }
                            let cleanup = plugin.handle_action_cancelled(
                                &active.urn,
                                &active.action,
                                &active.params,
                            );
                            if tokio::time::timeout(Duration::from_secs(1), cleanup)
                                .await
                                .is_err()
                            {
                                log::warn!("[{name}] cancellation cleanup timed out for action {action_id}");
                            }
                            log::debug!("[{name}] cancelled action {action_id}");
                        }
                    }
                    PluginCommand::CanStop => {
                        let can_stop = plugin.can_stop();
                        if let Err(e) = out_tx.send(PluginMessage::StopResponse { can_stop }).await {
                            log::warn!("[{name}] failed to send StopResponse: {e}");
                        }
                    }
                    PluginCommand::SubscriberCountChanged { entity_type, count } => {
                        subscriber_tx.send_modify(|counts| {
                            counts.insert(entity_type, count);
                        });
                    }
                }
            }
        }
    }

    log::info!("[{name}] hosted runtime exiting");
    Ok(())
}

/// Read each frame to completion in a task that is never cancelled between
/// messages by state notifications or action completions.
async fn read_loop<R: AsyncRead + Unpin>(
    name: String,
    mut reader: R,
    tx: mpsc::Sender<Result<Option<PluginCommand>, crate::transport::TransportError>>,
) {
    loop {
        let message = read_framed(&mut reader).await;
        let terminal = !matches!(&message, Ok(Some(_)));
        if tx.send(message).await.is_err() || terminal {
            break;
        }
    }
    log::debug!("[{name}] command reader exited");
}

/// Context for handling plugin actions and publishing subscriber transitions.
struct ActionContext<P: Plugin> {
    plugin: Arc<P>,
    name: String,
    tx: mpsc::Sender<PluginMessage>,
    previous: Arc<Mutex<HashMap<String, serde_json::Value>>>,
    publication_lock: Arc<Mutex<()>>,
    omit_entity_type: bool,
}

async fn subscriber_count_loop<P: Plugin>(
    ctx: ActionContext<P>,
    mut counts_rx: watch::Receiver<HashMap<String, usize>>,
) {
    let mut applied = HashMap::new();
    while counts_rx.changed().await.is_ok() {
        let counts = counts_rx.borrow_and_update().clone();
        for (entity_type, count) in counts {
            if applied.get(&entity_type) == Some(&count) {
                continue;
            }
            ctx.plugin
                .handle_subscriber_count_changed(entity_type.clone(), count)
                .await;
            applied.insert(entity_type, count);
        }
        send_all_entities(
            &*ctx.plugin,
            &ctx.tx,
            &ctx.name,
            &ctx.previous,
            &ctx.publication_lock,
            ctx.omit_entity_type,
        )
        .await;
    }
    log::debug!("[{}] subscriber-count worker exited", ctx.name);
}

/// Handle an incoming action: run plugin handler, send success/error, re-send entities.
async fn handle_action<P: Plugin>(
    ctx: ActionContext<P>,
    urn: Urn,
    action: String,
    action_id: Uuid,
    params: serde_json::Value,
) {
    match ctx.plugin.handle_action(urn, action, params).await {
        Ok(response_data) => {
            let data = if response_data.is_null() {
                None
            } else {
                Some(response_data)
            };
            if let Err(e) = ctx
                .tx
                .send(PluginMessage::ActionSuccess { action_id, data })
                .await
            {
                log::warn!("[{}] failed to send ActionSuccess: {e}", ctx.name);
                return;
            }
        }
        Err(e) => {
            log::error!("[{}] action {action_id} failed: {e}", ctx.name);
            if let Err(send_err) = ctx
                .tx
                .send(PluginMessage::ActionError {
                    action_id,
                    error: e.to_string(),
                    error_details: Some(crate::action_error::action_error_details(&e)),
                })
                .await
            {
                log::warn!("[{}] failed to send ActionError: {send_err}", ctx.name);
                return;
            }
        }
    }

    // Re-send entities after action, diffing against previous state
    // so that removed entities get EntityRemoved messages.
    send_all_entities(
        &*ctx.plugin,
        &ctx.tx,
        &ctx.name,
        &ctx.previous,
        &ctx.publication_lock,
        ctx.omit_entity_type,
    )
    .await;
}

/// Send all current entities to the daemon, diffing against previous state.
///
/// Updates the shared `previous` map in place for the next diff cycle.
async fn send_all_entities<P: Plugin>(
    plugin: &P,
    tx: &mpsc::Sender<PluginMessage>,
    name: &str,
    previous: &Arc<Mutex<HashMap<String, serde_json::Value>>>,
    publication_lock: &Arc<Mutex<()>>,
    omit_entity_type: bool,
) {
    let _publication_guard = publication_lock.lock().await;
    let entities = plugin.get_entities();
    let mut current: HashMap<String, serde_json::Value> = HashMap::new();

    let prev_snapshot = previous.lock().await.clone();

    for entity in &entities {
        let key = entity.urn.as_str().to_string();
        current.insert(key.clone(), entity.data.clone());

        // Only send if data changed or is new
        let changed = match prev_snapshot.get(&key) {
            Some(prev_data) => prev_data != &entity.data,
            None => true,
        };

        if changed {
            let msg = PluginMessage::EntityUpdated {
                urn: entity.urn.clone(),
                entity_type: (!omit_entity_type).then(|| entity.entity_type.clone()),
                data: entity.data.clone(),
            };
            if tx.send(msg).await.is_err() {
                log::warn!("[{name}] write channel closed during entity sync");
                *previous.lock().await = current;
                return;
            }
        }
    }

    // Send EntityRemoved for entities that no longer exist
    for prev_key in prev_snapshot.keys() {
        if !current.contains_key(prev_key) {
            let urn = match Urn::parse(prev_key) {
                Ok(u) => u,
                Err(e) => {
                    log::warn!("[{name}] failed to parse previous URN {prev_key}: {e}");
                    continue;
                }
            };
            let msg = PluginMessage::EntityRemoved {
                urn: urn.clone(),
                entity_type: (!omit_entity_type).then(|| urn.entity_type().to_string()),
            };
            if tx.send(msg).await.is_err() {
                log::warn!("[{name}] write channel closed during entity removal");
                *previous.lock().await = current;
                return;
            }
        }
    }

    *previous.lock().await = current;
}

/// Background task that writes queued messages to the socket.
async fn write_loop(
    name: String,
    mut writer: tokio::net::unix::OwnedWriteHalf,
    mut rx: mpsc::Receiver<PluginMessage>,
) {
    while let Some(msg) = rx.recv().await {
        if let Err(e) = write_framed(&mut writer, &msg).await {
            log::error!("[{name}] write error: {e}");
            break;
        }
    }
    log::info!("[{name}] write loop exited");
}

/// Get the daemon socket path.
///
/// Default: `$XDG_RUNTIME_DIR/waft/daemon.sock`
/// Override: `WAFT_DAEMON_SOCKET` environment variable
pub fn daemon_socket_path() -> PathBuf {
    if let Ok(custom) = std::env::var("WAFT_DAEMON_SOCKET") {
        return PathBuf::from(custom);
    }

    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| {
        #[allow(unsafe_code)]
        let uid = unsafe { libc::getuid() };
        format!("/run/user/{uid}")
    });

    let mut path = PathBuf::from(runtime_dir);
    path.push("waft");
    path.push("daemon.sock");
    path
}
