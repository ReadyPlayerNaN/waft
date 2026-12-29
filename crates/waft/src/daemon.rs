use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;

use log::{debug, error, info, warn};
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use uuid::Uuid;
use waft_protocol::urn::Urn;
use waft_protocol::{
    AppMessage, AppNotification, CAP_ACTION_CANCELLATION, CAP_DERIVED_ENTITY_TYPE, CAP_HANDSHAKE,
    CAP_SCHEMA_METADATA, CAP_STATUS_COMPLETE, CAP_STRUCTURED_ERRORS, HandshakeMessage, Hello,
    HelloAck, HelloError, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, PeerRole, PluginCommand,
    PluginMessage, ProtocolError,
};

use waft_protocol::entity::plugin::{self as plugin_entity, PluginState, PluginStatus};

use crate::action_tracker::ActionTracker;
use crate::connection::{ClientKind, Connection, ConnectionError, ReadHalf};
use crate::crash_tracker::{CrashOutcome, CrashTracker};
use crate::plugin_discovery::PluginDiscoveryCache;
use crate::plugin_host::HostedBackoff;
use crate::plugin_spawner::PluginSpawner;
use crate::registry::{AppRegistry, PluginRegistry};

/// Run one unit of main-loop work, containing panics instead of letting
/// them kill the daemon. A panic can leave partial state behind (e.g. a
/// half-updated map), which is logged with the panic payload; the loop
/// itself keeps serving.
async fn run_protected(work: impl Future<Output = ()>) {
    use futures_util::FutureExt;
    let outcome = std::panic::AssertUnwindSafe(work).catch_unwind().await;
    if let Err(panic) = outcome {
        let payload = panic_payload(&panic);
        error!("main-loop handler panicked, daemon continues: {payload}");
    }
}

/// Extract a printable message from a panic payload.
fn panic_payload(panic: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

fn is_session_plugin(name:&str)->bool{matches!(name,"niri"|"keyboard-layout"|"awww"|"brightness"|"sunsetr"|"activity")}

/// Cached entity data: (urn, entity_type, data).
struct CachedEntity {
    urn: Urn,
    entity_type: String,
    data: serde_json::Value,
}

/// Event from a connection reader.
pub(crate) enum Event {
    SessionRequest(Box<Connection>, AppMessage),
    SessionEnded(std::path::PathBuf,Uuid),
    /// A message was received from a connection.
    Message(Uuid, Vec<u8>),
    /// A connection disconnected or errored.
    Disconnected(Uuid, Option<ConnectionError>),
    /// An in-process hosted runtime ended (see `crate::plugin_host`).
    /// `reason` is `None` for a clean exit, `Some` for a failure.
    HostedExited {
        name: String,
        conn_id: Uuid,
        lived: std::time::Duration,
        reason: Option<String>,
    },
}

/// Pending CanStop request awaiting a plugin response.
struct PendingCanStop {
    plugin_conn_id: Uuid,
    retry_at: tokio::time::Instant,
}

/// The waft daemon: accepts connections, identifies clients, routes messages.
pub struct WaftDaemon {
    listener: UnixListener,
    session_plugins:Option<PluginDiscoveryCache>,
    partitions:HashMap<std::path::PathBuf,(Uuid,mpsc::Sender<Event>)>,
    connections: HashMap<Uuid, Connection>,
    plugin_registry: PluginRegistry,
    app_registry: AppRegistry,
    action_tracker: ActionTracker,
    entity_cache: HashMap<String, CachedEntity>,
    /// Identities only: a later crash may trip the breaker before the
    /// replacement republishes. Never include stale data in Status snapshots.
    stale_entities: HashSet<Urn>,
    /// Pending CanStop retries: plugin_name -> retry info.
    pending_can_stops: HashMap<String, PendingCanStop>,
    plugin_spawner: PluginSpawner,
    crash_tracker: CrashTracker,
    /// Plugins currently in a graceful CanStop shutdown (not a crash).
    graceful_stops: HashSet<String>,
    /// Plugins that were stopped gracefully and remain stopped until respawned.
    stopped_plugins: HashSet<String>,
    /// Built-in plugins hosted in-process: name -> definition.
    hosted: HashMap<String, waft_plugin_basics::BuiltinEntry>,
    /// Scheduled in-process restarts: name -> retry at.
    pending_hosted_restarts: HashMap<String, tokio::time::Instant>,
    /// Restart backoff state per hosted identity.
    hosted_backoff: HashMap<String, HostedBackoff>,
    event_rx: mpsc::Receiver<Event>,
    event_tx: mpsc::Sender<Event>,
}

impl WaftDaemon {
    pub fn new(socket_path: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let mut user=PluginDiscoveryCache::build();let mut graphical=user.clone();
        graphical.retain_plugins(is_session_plugin);user.retain_plugins(|n|!is_session_plugin(n));
        let mut router=Self::with_cache(socket_path,waft_plugin_basics::entries(),user)?;
        router.session_plugins=Some(graphical);Ok(router)
    }

    /// Like [`new`](Self::new), but with an explicit list of built-in
    /// plugins to host in-process (used by tests).
    #[allow(dead_code, reason = "public library constructor; this module is also compiled privately in the CLI")]
    pub fn with_hosted_entries(
        socket_path: &Path,
        hosted: Vec<waft_plugin_basics::BuiltinEntry>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Self::with_cache(socket_path,hosted,PluginDiscoveryCache::build())
    }
    fn with_cache(socket_path:&Path,hosted:Vec<waft_plugin_basics::BuiltinEntry>,discovery_cache:PluginDiscoveryCache)->Result<Self,Box<dyn std::error::Error+Send+Sync>>{
        let listener = UnixListener::bind(socket_path)?;
        let (event_tx, event_rx) = mpsc::channel(256);

        // Build the discovery cache on a blocking thread so we don't block the
        // tokio runtime during process spawning and I/O.

        let hosted_specs = hosted
            .iter()
            .map(|e| crate::plugin_spawner::HostedSpec {
                name: e.name.clone(),
                entity_types: e.entity_types.clone(),
                description: e.description.clone(),
                exclusive_actions: e.exclusive_actions.clone(),
            })
            .collect();
        let plugin_spawner = PluginSpawner::new(discovery_cache, hosted_specs);

        Ok(WaftDaemon {
            listener,session_plugins:None,partitions:HashMap::new(),
            connections: HashMap::new(),
            plugin_registry: PluginRegistry::new(),
            app_registry: AppRegistry::new(),
            action_tracker: ActionTracker::new(),
            entity_cache: HashMap::new(),
            stale_entities: HashSet::new(),
            pending_can_stops: HashMap::new(),
            plugin_spawner,
            crash_tracker: CrashTracker::new(),
            graceful_stops: HashSet::new(),
            stopped_plugins: HashSet::new(),
            hosted: hosted.into_iter().map(|e| (e.name.clone(), e)).collect(),
            pending_hosted_restarts: HashMap::new(),
            hosted_backoff: HashMap::new(),
            event_rx,
            event_tx,
        })
    }

    /// Notifications arrive independently of any UI subscription, including before login to a compositor.
    pub fn start_user_services(&mut self) {
        self.ensure_plugins_for_entity_type(waft_protocol::entity::notification::NOTIFICATION_ENTITY_TYPE);
    }

    /// Compute the next wakeup time: the earliest of action timeout, CanStop
    /// retry, or hosted restart.
    fn next_wakeup(&self) -> Option<tokio::time::Instant> {
        let action_deadline = self
            .action_tracker
            .next_deadline()
            .map(tokio::time::Instant::from_std);

        let can_stop_deadline = self.pending_can_stops.values().map(|p| p.retry_at).min();

        let hosted_deadline = self.pending_hosted_restarts.values().copied().min();

        [action_deadline, can_stop_deadline, hosted_deadline]
            .into_iter()
            .flatten()
            .min()
    }

    pub async fn run(mut self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        loop {
            // Sleep until the next deadline (action timeout, CanStop retry,
            // hosted restart), or wait indefinitely if nothing is pending.
            let wakeup = self.next_wakeup();
            let timeout_sleep = match wakeup {
                Some(deadline) => tokio::time::sleep_until(deadline),
                None => tokio::time::sleep_until(
                    tokio::time::Instant::now() + std::time::Duration::from_secs(86400),
                ),
            };
            tokio::pin!(timeout_sleep);

            tokio::select! {
                accept = self.listener.accept() => {
                    match accept {
                        Ok((stream, _)) => {
                            let (conn, read_half) = Connection::new(stream);
                            let conn_id = conn.id;
                            debug!("new connection: {conn_id}");
                            self.connections.insert(conn_id, conn);

                            // Spawn read loop for this connection
                            let tx = self.event_tx.clone();
                            tokio::spawn(Self::read_loop(read_half, tx));
                        }
                        Err(e) => {
                            error!("accept error: {e}");
                        }
                    }
                }

                Some(event) = self.event_rx.recv() => {
                    run_protected(async {
                        self.process_event(event).await;
                    })
                    .await;
                }

                _ = &mut timeout_sleep => {
                    run_protected(async {
                        self.handle_timeouts().await;
                        self.handle_can_stop_retries().await;
                        self.handle_hosted_restarts();
                    })
                    .await;
                }
            }
        }
    }


    /// Process one queued event (message, disconnect, hosted-runtime exit).
    async fn process_event(&mut self, event: Event) {
        match event {
            Event::SessionEnded(path,id)=>{if self.partitions.get(&path).is_some_and(|(current,_)|*current==id){self.partitions.remove(&path);}},
            Event::SessionRequest(view,msg)=>{let id=view.id;self.connections.entry(id).or_insert(*view);if let Err(e)=self.handle_app_message(id,msg).await{warn!("session request failed: {e}");}},
            Event::Message(conn_id, bytes) => {
                // Drop messages for connections that are already gone (e.g.
                // a hosted runtime's outbound pump racing its own teardown).
                if !self.connections.contains_key(&conn_id) {
                    debug!("dropping message for removed connection {conn_id}");
                    return;
                }
                if let Err(e) = self.handle_message(conn_id, &bytes).await {
                    warn!("error handling message from {conn_id}: {e}");
                    self.remove_connection(conn_id).await;
                }
            }
            Event::Disconnected(conn_id, err) => {
                if let Some(e) = err {
                    debug!("connection {conn_id} error: {e}");
                } else {
                    debug!("connection {conn_id} disconnected");
                }
                self.remove_connection(conn_id).await;
            }
            Event::HostedExited {
                name,
                conn_id,
                lived,
                reason,
            } => {
                self.handle_hosted_exited(&name, conn_id, lived, reason).await;
            }
        }
    }

    /// Restart hosted runtimes whose backoff has elapsed.
    fn handle_hosted_restarts(&mut self) {
        let now = tokio::time::Instant::now();
        let due: Vec<String> = self
            .pending_hosted_restarts
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(name, _)| name.clone())
            .collect();
        for name in due {
            self.pending_hosted_restarts.remove(&name);
            if self.plugin_registry.connection_for_plugin(&name).is_some() {
                debug!("hosted plugin {name} already running, skipping restart");
                continue;
            }
            if !self.plugin_has_subscribers(&name) {
                info!("hosted plugin {name} has no subscribers anymore, not restarting");
                continue;
            }
            self.start_hosted_plugin(&name);
        }
    }

    /// Schedule an in-process restart after the backoff delay.
    fn schedule_hosted_restart(&mut self, name: &str, lived: std::time::Duration) {
        let delay = self
            .hosted_backoff
            .entry(name.to_string())
            .or_default()
            .next(lived);
        let at = tokio::time::Instant::now() + delay;
        info!("[{name}] restarting hosted plugin in {delay:?}");
        self.pending_hosted_restarts.insert(name.to_string(), at);
    }

    /// Tear a failed hosted identity down and schedule its rebuild.
    async fn handle_hosted_exited(
        &mut self,
        name: &str,
        conn_id: Uuid,
        lived: std::time::Duration,
        reason: Option<String>,
    ) {
        match reason {
            None => {
                info!("[{name}] hosted runtime ended cleanly, not restarting");
                self.remove_connection(conn_id).await;
            }
            Some(reason) => {
                warn!("[{name}] hosted runtime failed after {lived:?}: {reason}");
                // Full disconnect semantics (entity cache clear, registry
                // removal, crash tracking, EntityStale to subscribers) with
                // the restart going through the backoff scheduler instead of
                // the immediate process-respawn path.
                self.remove_connection(conn_id).await;
                if self.crash_tracker.circuit_broken(name) {
                    warn!("[{name}] circuit breaker tripped, hosted plugin stays down until demanded");
                } else if self.plugin_has_subscribers(name) {
                    self.schedule_hosted_restart(name, lived);
                } else {
                    info!("[{name}] hosted plugin failed but has no subscribers, not restarting");
                }
            }
        }
    }

    /// Start in-process hosted plugins and spawn process plugins covering
    /// an entity type, on demand.
    fn ensure_plugins_for_entity_type(&mut self, entity_type: &str) {
        self.ensure_hosted_for_entity_type(entity_type);
        self.plugin_spawner.ensure_plugin_for_entity_type(entity_type);
    }

    /// Start (or ensure) in-process hosted plugins covering an entity type.
    pub(crate) fn ensure_hosted_for_entity_type(&mut self, entity_type: &str) {
        let names: Vec<String> = self
            .hosted
            .iter()
            .filter(|(_, entry)| entry.entity_types.iter().any(|et| et == entity_type))
            .map(|(name, _)| name.clone())
            .collect();
        for name in names {
            // Subscription and cache-miss requests must not bypass a pending
            // crash delay. The timer rechecks demand before it restarts.
            if self.plugin_registry.connection_for_plugin(&name).is_some()
                || self.pending_hosted_restarts.contains_key(&name)
            {
                continue;
            }
            self.start_hosted_plugin(&name);
        }
    }

    /// Start one in-process hosted plugin: virtual connection + supervised
    /// runtime monitor.
    fn start_hosted_plugin(&mut self, name: &str) {
        let Some(entry) = self.hosted.get(name).cloned() else {
            return;
        };
        let conn_id = Uuid::new_v4();
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let conn = Connection::in_process(
            conn_id,
            ClientKind::Plugin {
                name: name.to_string(),
            },
            cmd_tx,
        );
        self.connections.insert(conn_id, conn);
        // Hosted connections skip the socket handshake but need the same
        // initial demand and lifecycle notifications, including on restart.
        self.register_plugin(name, conn_id);
        self.emit_plugin_status(name);
        let monitor = crate::plugin_host::host_monitor(
            name.to_string(),
            conn_id,
            entry,
            cmd_rx,
            self.event_tx.clone(),
        );
        tokio::spawn(monitor);
        info!("started hosted plugin '{name}' (conn {conn_id})");
    }

    /// Background task that reads messages from a connection and forwards them as events.
    async fn read_loop(mut read_half: ReadHalf, tx: mpsc::Sender<Event>) {
        let conn_id = read_half.id;
        loop {
            match read_half.read_message().await {
                Ok(Some(bytes)) => {
                    if tx.send(Event::Message(conn_id, bytes)).await.is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = tx.send(Event::Disconnected(conn_id, None)).await;
                    break;
                }
                Err(e) => {
                    let _ = tx.send(Event::Disconnected(conn_id, Some(e))).await;
                    break;
                }
            }
        }
    }

    /// Route a raw message from a connection based on its current client kind.
    async fn handle_message(
        &mut self,
        conn_id: Uuid,
        bytes: &[u8],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let is_unknown = matches!(
            self.connections.get(&conn_id).map(|c| &c.kind),
            Some(ClientKind::Unknown)
        );

        if is_unknown {
            self.identify_and_handle(conn_id, bytes).await
        } else {
            let is_plugin = matches!(
                self.connections.get(&conn_id).map(|c| &c.kind),
                Some(ClientKind::Plugin { .. })
            );

            if is_plugin {
                let msg: PluginMessage = serde_json::from_slice(bytes)?;
                self.handle_plugin_message(conn_id, msg).await
            } else {
                let msg: AppMessage = serde_json::from_slice(bytes)?;
                self.handle_app_message(conn_id, msg).await
            }
        }
    }

    fn supported_capabilities() -> Vec<String> {
        vec![
            CAP_HANDSHAKE.to_string(),
            CAP_STRUCTURED_ERRORS.to_string(),
            CAP_DERIVED_ENTITY_TYPE.to_string(),
            CAP_STATUS_COMPLETE.to_string(),
            CAP_SCHEMA_METADATA.to_string(),
            CAP_ACTION_CANCELLATION.to_string(),
        ]
    }

    fn top_level_type(bytes: &[u8]) -> Option<String> {
        let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        value.get("type")?.as_str().map(ToString::to_string)
    }

    async fn handle_hello(
        &mut self,
        conn_id: Uuid,
        hello: Hello,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let overlap_min = hello.min_version.max(MIN_PROTOCOL_VERSION);
        let overlap_max = hello.max_version.min(PROTOCOL_VERSION);
        if overlap_min > overlap_max {
            let error = ProtocolError::handshake_incompatible(
                format!(
                    "no supported protocol version overlap (peer {}-{}, daemon {}-{})",
                    hello.min_version, hello.max_version, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION
                ),
                serde_json::json!({
                    "peer_min_version": hello.min_version,
                    "peer_max_version": hello.max_version,
                    "daemon_min_version": MIN_PROTOCOL_VERSION,
                    "daemon_max_version": PROTOCOL_VERSION,
                }),
            );
            if let Some(conn) = self.connections.get(&conn_id) {
                let _ = conn
                    .send(&HandshakeMessage::HelloError(HelloError {
                        error: error.clone(),
                    }))
                    .await;
            }
            return Err(error.message.into());
        }

        if hello.role == PeerRole::Plugin && hello.plugin_name.is_none() {
            let error = ProtocolError::validation("plugin hello missing plugin_name");
            if let Some(conn) = self.connections.get(&conn_id) {
                let _ = conn
                    .send(&HandshakeMessage::HelloError(HelloError {
                        error: error.clone(),
                    }))
                    .await;
            }
            return Err(error.message.into());
        }

        let supported = Self::supported_capabilities();
        let capabilities: Vec<String> = hello
            .capabilities
            .into_iter()
            .filter(|cap| supported.contains(cap))
            .collect();
        let negotiated_version = overlap_max;

        if let Some(conn) = self.connections.get_mut(&conn_id) {
            conn.protocol.session=hello.session;
            conn.protocol.legacy = false;
            conn.protocol.negotiated_version = Some(negotiated_version);
            conn.protocol.implementation = Some(hello.implementation.clone());
            conn.protocol.capabilities = capabilities.iter().cloned().collect();
            conn.kind = match hello.role {
                PeerRole::App => ClientKind::App {
                    subscriptions: Default::default(),
                    in_flight_status: Default::default(),
                },
                PeerRole::Plugin => ClientKind::Plugin {
                    name: hello.plugin_name.clone().expect("validated above"),
                },
            };
        }

        if let Some(conn) = self.connections.get(&conn_id) {
            conn.send(&HandshakeMessage::HelloAck(HelloAck {
                negotiated_version,
                capabilities: capabilities.clone(),
            }))
            .await?;
        }

        if hello.role == PeerRole::Plugin {
            let plugin_name = hello.plugin_name.expect("checked above");
            self.register_plugin(&plugin_name, conn_id);
            self.emit_plugin_status(&plugin_name);
        }
        Ok(())
    }

    /// First message from a connection identifies it as plugin or app.
    async fn identify_and_handle(
        &mut self,
        conn_id: Uuid,
        bytes: &[u8],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if Self::top_level_type(bytes).as_deref() == Some("Hello") {
            let msg: HandshakeMessage = serde_json::from_slice(bytes)?;
            if let HandshakeMessage::Hello(hello) = msg {
                return self.handle_hello(conn_id, hello).await;
            }
            return Err("unexpected non-Hello first handshake frame".into());
        }

        // Try plugin message first (EntityUpdated/EntityRemoved identify a plugin)
        if let Ok(msg) = serde_json::from_slice::<PluginMessage>(bytes) {
            let plugin_name = match &msg {
                PluginMessage::EntityUpdated { urn, .. }
                | PluginMessage::EntityRemoved { urn, .. } => urn.plugin().to_string(),
                _ => {
                    return Err(
                        "plugin must send EntityUpdated or EntityRemoved as first message".into(),
                    );
                }
            };

            if let Some(conn) = self.connections.get_mut(&conn_id) {
                conn.protocol = crate::connection::ProtocolState::legacy();
                conn.kind = ClientKind::Plugin {
                    name: plugin_name.clone(),
                };
            }
            self.register_plugin(&plugin_name, conn_id);
            let result = self.handle_plugin_message(conn_id, msg).await;
            // Emit updated plugin-status (now Running)
            self.emit_plugin_status(&plugin_name);
            return result;
        }

        // Try app message
        if let Ok(msg) = serde_json::from_slice::<AppMessage>(bytes) {
            if let Some(conn) = self.connections.get_mut(&conn_id) {
                conn.protocol = crate::connection::ProtocolState::legacy();
                conn.kind = ClientKind::App {
                    subscriptions: Default::default(),
                    in_flight_status: Default::default(),
                };
            }
            debug!("connection {conn_id} identified as app");
            return self.handle_app_message(conn_id, msg).await;
        }

        Err("could not parse first message as HandshakeMessage, PluginMessage or AppMessage".into())
    }

    fn connection_supports_derived_entity_type(&self, conn_id: Uuid) -> bool {
        self.connections
            .get(&conn_id)
            .is_some_and(|conn| conn.protocol.supports_derived_entity_type())
    }

    async fn broadcast_to_subscribers(&mut self, entity_type: &str, notification: AppNotification) {
        let subscribers = self.app_registry.subscribers(entity_type);
        let mut stalled = Vec::new();
        for app_id in subscribers {
            if let Err(error) = self
                .send_app_notification(app_id, notification.clone())
                .await
            {
                warn!("failed to forward entity update to {app_id}: {error}");
                if matches!(error, ConnectionError::Backpressure) {
                    stalled.push(app_id);
                }
            }
        }
        for app_id in stalled {
            warn!("disconnecting stalled app {app_id}");
            self.remove_connection(app_id).await;
        }
    }

    async fn send_app_notification(
        &self,
        conn_id: Uuid,
        notification: AppNotification,
    ) -> Result<(), ConnectionError> {
        self.send_app_notification_inner(conn_id, notification, false)
            .await
    }

    /// Send a lifecycle response through the priority queue. Action results
    /// must not be dropped behind a full entity-update queue after the action
    /// has already been resolved.
    async fn send_app_control_notification(
        &self,
        conn_id: Uuid,
        notification: AppNotification,
    ) -> Result<(), ConnectionError> {
        self.send_app_notification_inner(conn_id, notification, true)
            .await
    }

    async fn send_app_notification_inner(
        &self,
        conn_id: Uuid,
        notification: AppNotification,
        control: bool,
    ) -> Result<(), ConnectionError> {
        let adapted = self.adapt_app_notification(conn_id, notification);
        match self.connections.get(&conn_id) {
            Some(conn) if control => conn.send_control(&adapted).await,
            Some(conn) => conn.send(&adapted).await,
            None => Err(ConnectionError::Closed),
        }
    }

    fn adapt_app_notification(
        &self,
        conn_id: Uuid,
        notification: AppNotification,
    ) -> AppNotification {
        match notification {
            AppNotification::EntityUpdated {
                urn,
                entity_type,
                data,
            } => AppNotification::EntityUpdated {
                urn,
                entity_type: if self.connection_supports_derived_entity_type(conn_id) {
                    None
                } else {
                    entity_type
                },
                data,
            },
            AppNotification::EntityRemoved { urn, entity_type } => AppNotification::EntityRemoved {
                urn,
                entity_type: if self.connection_supports_derived_entity_type(conn_id) {
                    None
                } else {
                    entity_type
                },
            },
            AppNotification::EntityStale { urn, entity_type } => AppNotification::EntityStale {
                urn,
                entity_type: if self.connection_supports_derived_entity_type(conn_id) {
                    None
                } else {
                    entity_type
                },
            },
            AppNotification::EntityOutdated { urn, entity_type } => {
                AppNotification::EntityOutdated {
                    urn,
                    entity_type: if self.connection_supports_derived_entity_type(conn_id) {
                        None
                    } else {
                        entity_type
                    },
                }
            }
            other => other,
        }
    }

    fn validate_plugin_entity_type(
        &self,
        conn_id: Uuid,
        urn: &Urn,
        explicit_entity_type: Option<&str>,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let derived = urn.entity_type().to_string();
        if let Some(explicit) = explicit_entity_type
            && explicit != derived
        {
            let negotiated = self
                .connections
                .get(&conn_id)
                .is_some_and(|conn| !conn.protocol.legacy);
            if negotiated {
                return Err(ProtocolError::validation(format!(
                    "entity_type mismatch for {urn}: explicit '{explicit}' != derived '{derived}'"
                ))
                .message
                .into());
            }
            warn!(
                "legacy plugin {conn_id} sent mismatched entity_type for {urn}: '{explicit}' != '{derived}'"
            );
            return Err("legacy plugin entity_type mismatch".into());
        }
        Ok(derived)
    }

    /// Handle a message from a plugin.
    async fn handle_plugin_message(
        &mut self,
        conn_id: Uuid,
        msg: PluginMessage,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match msg {
            PluginMessage::EntityUpdated {
                ref urn,
                ref entity_type,
                ref data,
            } => {
                let canonical_entity_type =
                    self.validate_plugin_entity_type(conn_id, urn, entity_type.as_deref())?;
                self.stale_entities.remove(urn);
                self.entity_cache.insert(
                    urn.as_str().to_string(),
                    CachedEntity {
                        urn: urn.clone(),
                        entity_type: canonical_entity_type.clone(),
                        data: data.clone(),
                    },
                );

                self.broadcast_to_subscribers(
                    &canonical_entity_type,
                    AppNotification::EntityUpdated {
                        urn: urn.clone(),
                        entity_type: Some(canonical_entity_type.clone()),
                        data: data.clone(),
                    },
                )
                .await;
            }

            PluginMessage::EntityRemoved {
                ref urn,
                ref entity_type,
            } => {
                let canonical_entity_type =
                    self.validate_plugin_entity_type(conn_id, urn, entity_type.as_deref())?;
                self.stale_entities.remove(urn);
                self.entity_cache.remove(urn.as_str());

                self.broadcast_to_subscribers(
                    &canonical_entity_type,
                    AppNotification::EntityRemoved {
                        urn: urn.clone(),
                        entity_type: Some(canonical_entity_type.clone()),
                    },
                )
                .await;
            }

            PluginMessage::ActionSuccess { action_id, data } => {
                if let Some(action) = self.action_tracker.resolve(action_id) {
                    if let Err(e) = self
                        .send_app_control_notification(
                            action.app_conn_id,
                            AppNotification::ActionSuccess { action_id, data },
                        )
                        .await
                    {
                        warn!(
                            "failed to forward ActionSuccess to {}: {e}",
                            action.app_conn_id
                        );
                    }
                } else {
                    warn!("ActionSuccess for unknown action {action_id}");
                }
            }

            PluginMessage::ActionError {
                action_id,
                error,
                error_details,
            } => {
                if let Some(action) = self.action_tracker.resolve(action_id) {
                    if let Err(e) = self
                        .send_app_control_notification(
                            action.app_conn_id,
                            AppNotification::ActionError {
                                action_id,
                                error,
                                error_details,
                            },
                        )
                        .await
                    {
                        warn!(
                            "failed to forward ActionError to {}: {e}",
                            action.app_conn_id
                        );
                    }
                } else {
                    warn!("ActionError for unknown action {action_id}");
                }
            }

            PluginMessage::StopResponse { can_stop } => {
                let plugin_name = self.connections.get(&conn_id).and_then(|c| match &c.kind {
                    ClientKind::Plugin { name } => Some(name.clone()),
                    _ => None,
                });

                if let Some(ref name) = plugin_name {
                    // Demand may have changed while CanStop was in flight.
                    if self.plugin_has_subscribers(name) {
                        debug!("plugin {name} now has subscribers, ignoring CanStop response");
                        self.pending_can_stops.remove(name.as_str());
                    } else if can_stop {
                        info!("plugin {name} confirmed it can stop, disconnecting");
                        self.pending_can_stops.remove(name.as_str());
                        self.graceful_stops.insert(name.clone());
                        self.remove_connection(conn_id).await;
                    } else {
                        debug!("plugin {name} cannot stop, will retry in 30s");
                        self.pending_can_stops.insert(
                            name.clone(),
                            PendingCanStop {
                                plugin_conn_id: conn_id,
                                retry_at: tokio::time::Instant::now()
                                    + std::time::Duration::from_secs(30),
                            },
                        );
                    }
                }
            }
        }

        Ok(())
    }

    fn partition(&mut self,session:&waft_protocol::graphical_session::GraphicalSession)->Result<mpsc::Sender<Event>,Box<dyn std::error::Error+Send+Sync>> {
        let path=session.socket_path().ok_or("missing compositor socket path")?;
        if let Some((_,tx))=self.partitions.get(&path) && !tx.is_closed(){return Ok(tx.clone());}
        let runtime=std::env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?;
        let dir=tempfile::Builder::new().prefix("waft-session-").tempdir_in(runtime)?;let socket=dir.path().join("plugins.sock");
        let mut router=Self::with_cache(&socket,vec![],self.session_plugins.as_ref().ok_or("not a user router")?.clone())?;
        router.plugin_spawner.session=Some((session.clone(),socket));let tx=router.event_tx.clone();let id=Uuid::new_v4();let parent=self.event_tx.clone();let key=path.clone();
        type RouterTask = std::pin::Pin<Box<dyn Future<Output=Result<(),Box<dyn std::error::Error+Send+Sync>>>+Send>>;
        let task: RouterTask = Box::pin(router.run());
        tokio::spawn(async move{let _dir=dir;let watch=async{use tokio::io::AsyncReadExt;let mut connection=tokio::net::UnixStream::connect(&path).await?;let mut b=[0;512];while connection.read(&mut b).await?!=0{}Ok::<_,std::io::Error>(())};tokio::select!{r=task=>if let Err(e)=r{warn!("partition failed: {e}")},r=watch=>if let Err(e)=r{warn!("compositor disconnected: {e}")}}if parent.send(Event::SessionEnded(path,id)).await.is_err(){debug!("user router stopped");}});
        self.partitions.insert(key,(id,tx.clone()));Ok(tx)
    }
    /// Handle a message from an app.
    async fn handle_app_message(
        &mut self,
        conn_id: Uuid,
        msg: AppMessage,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let scoped=self.session_plugins.as_ref().is_some_and(|p|match &msg{AppMessage::Subscribe{entity_type}|AppMessage::Unsubscribe{entity_type}|AppMessage::Status{entity_type}=>!p.binaries_for_entity_type(entity_type).is_empty(),AppMessage::TriggerAction{urn,..}=>is_session_plugin(urn.plugin()),_=>false});
        if scoped {let conn=self.connections.get(&conn_id).ok_or("missing client")?;if let Some(session)=conn.protocol.session.clone(){let view=conn.session_view();let tx=self.partition(&session)?;tx.try_send(Event::SessionRequest(Box::new(view),msg)).map_err(|_|"compositor partition unavailable")?;return Ok(());} }
        match msg {
            AppMessage::Subscribe { entity_type } => {
                self.app_registry.subscribe(entity_type.clone(), conn_id);
                debug!("app {conn_id} subscribed to {entity_type}");

                // A retry belongs to one idle period. A later last unsubscribe
                // must probe immediately, not wait out the previous countdown.
                if !self.pending_can_stops.is_empty() {
                    for name in self.providers_for_entity_type(&entity_type) {
                        self.pending_can_stops.remove(&name);
                    }
                }

                self.broadcast_subscriber_count_for_entity_type(&entity_type)
                    .await;

                // Track subscription in connection state
                if let Some(conn) = self.connections.get_mut(&conn_id)
                    && let ClientKind::App { subscriptions, .. } = &mut conn.kind
                {
                    subscriptions.insert(entity_type.clone());
                }

                // For plugin-status, the daemon itself produces entities --
                // no external plugin to spawn. Send all known statuses to this app.
                if entity_type == plugin_entity::ENTITY_TYPE {
                    self.emit_all_plugin_statuses_to(conn_id).await;
                } else {
                    // Start in-process hosted plugins and spawn process
                    // plugins on demand if none is connected for this entity type
                    self.ensure_plugins_for_entity_type(&entity_type);
                }
            }

            AppMessage::Unsubscribe { entity_type } => {
                // Only a membership change can start a new idle period. A
                // duplicate unsubscribe must not generate a second CanStop.
                if let Some(conn) = self.connections.get_mut(&conn_id)
                    && let ClientKind::App {
                        subscriptions,
                        in_flight_status,
                    } = &mut conn.kind
                {
                    in_flight_status.remove(&entity_type);
                    if !subscriptions.remove(&entity_type) {
                        return Ok(());
                    }
                }
                self.app_registry.unsubscribe(&entity_type, conn_id);
                self.forget_unobserved_stale_entities(&entity_type);
                debug!("app {conn_id} unsubscribed from {entity_type}");

                self.broadcast_subscriber_count_for_entity_type(&entity_type)
                    .await;

                // Check if any plugin now has zero subscribers and can be stopped
                self.check_can_stop_for_entity_type(&entity_type).await;
            }

            AppMessage::Status { entity_type } => {
                debug!("app {conn_id} requested status for {entity_type}");

                if let Some(conn) = self.connections.get_mut(&conn_id)
                    && let ClientKind::App {
                        in_flight_status, ..
                    } = &mut conn.kind
                    && !in_flight_status.insert(entity_type.clone())
                {
                    let _ = self
                        .send_app_notification(
                            conn_id,
                            AppNotification::ProtocolError {
                                error: ProtocolError::validation(format!(
                                    "duplicate in-flight Status request for entity type '{entity_type}'"
                                )),
                            },
                        )
                        .await;
                    return Ok(());
                }

                let meta = entity_type == plugin_entity::ENTITY_TYPE;
                if !meta && !self.entity_cache.values().any(|c| c.entity_type == entity_type) {
                    self.ensure_plugins_for_entity_type(&entity_type);
                }

                let omit_entity_type = self.connection_supports_derived_entity_type(conn_id);
                let notifications = self
                    .entity_cache
                    .values()
                    .filter(|cached| cached.entity_type == entity_type)
                    .map(|cached| AppNotification::EntityUpdated {
                        urn: cached.urn.clone(),
                        entity_type: (!omit_entity_type).then(|| cached.entity_type.clone()),
                        data: cached.data.clone(),
                    });
                let complete = std::iter::once(AppNotification::StatusComplete {
                    entity_type: entity_type.clone(),
                });

                // One queue entry preserves snapshot/update ordering and lets
                // the per-connection writer handle socket backpressure.
                let send_result = match self.connections.get(&conn_id) {
                    Some(conn) if meta => {
                        conn.send_batch(self.plugin_status_snapshot(conn_id).chain(complete))
                    }
                    Some(conn) => conn.send_batch(notifications.chain(complete)),
                    None => Err(ConnectionError::Closed),
                };

                if let Some(conn) = self.connections.get_mut(&conn_id)
                    && let ClientKind::App {
                        in_flight_status, ..
                    } = &mut conn.kind
                {
                    in_flight_status.remove(&entity_type);
                }

                if let Err(e) = send_result {
                    match e {
                        ConnectionError::Closed => {
                            debug!(
                                "app {conn_id} disconnected during Status reply for {entity_type}"
                            );
                        }
                        other => {
                            warn!("failed to queue Status reply to {conn_id}: {other}");
                        }
                    }
                    self.remove_connection(conn_id).await;
                }
            }

            AppMessage::TriggerAction {
                urn,
                action,
                action_id,
                params,
                timeout_ms,
            } => {
                let plugin_conn_id = self.plugin_registry.connection_for_urn(&urn);

                if plugin_conn_id.is_none() {
                    let entity_type = urn.root_entity_type().to_string();
                    // Plugin activation is subscription-driven. Requesting an
                    // action must not block the daemon event loop waiting for
                    // a provider to appear; callers should subscribe/request
                    // status first and retry after activation.
                    self.ensure_plugins_for_entity_type(&entity_type);
                }

                if let Some(plugin_conn_id) = plugin_conn_id {
                    // Admission control is manifest-driven: the plugin
                    // declares which of its actions are non-reentrant
                    // (`exclusive_actions`); undeclared actions are always
                    // admitted. Independent entities remain concurrent.
                    let exclusive = self
                        .plugin_registry
                        .plugin_name_for_connection(plugin_conn_id)
                        .is_some_and(|name| {
                            self.plugin_spawner
                                .exclusive_actions(&name)
                                .contains(&action)
                        });
                    // Both URNs and action names may contain colons. Prefix the
                    // URN byte length so the pair has an unambiguous boundary.
                    let admission_key = exclusive.then(|| format!("{}:{urn}{action}", urn.as_str().len()));
                    let accepted = match admission_key {
                        Some(key) => self.action_tracker.track_with_key(
                            action_id,
                            conn_id,
                            plugin_conn_id,
                            timeout_ms,
                            Some(key),
                        ),
                        None => self.action_tracker.track(
                            action_id,
                            conn_id,
                            plugin_conn_id,
                            timeout_ms,
                        ),
                    };
                    if !accepted {
                        self.send_app_control_notification(
                            conn_id,
                            AppNotification::ActionError {
                                action_id,
                                error: "action ID already in flight".to_string(),
                                error_details: Some(ProtocolError::action(
                                    "action ID already in flight",
                                )),
                            },
                        )
                        .await?;
                        return Ok(());
                    }

                    let mut params=params;
                    if matches!(urn.plugin(),"xdg-apps"|"internal-apps") && matches!(action.as_str(),"open"|"open-page") {
                        if !params.is_object(){params=serde_json::json!({});}
                        params["_waft_session"]=serde_json::to_value(self.connections.get(&conn_id).and_then(|c|c.protocol.session.as_ref()))?;
                    }
                    let cmd = PluginCommand::TriggerAction {
                        urn,
                        action,
                        action_id,
                        params,
                    };

                    if let Some(plugin_conn) = self.connections.get(&plugin_conn_id)
                        && let Err(e) = plugin_conn.send(&cmd).await
                    {
                        warn!("failed to forward TriggerAction to plugin: {e}");
                        if let Some(action) = self.action_tracker.resolve(action_id) {
                            let _ = self
                                .send_app_control_notification(
                                    action.app_conn_id,
                                    AppNotification::ActionError {
                                        action_id,
                                        error: format!("plugin communication failed: {e}"),
                                        error_details: Some(ProtocolError::action(format!(
                                            "plugin communication failed: {e}"
                                        ))),
                                    },
                                )
                                .await;
                        }
                    }
                } else {
                    let _ = self
                        .send_app_control_notification(
                            conn_id,
                            AppNotification::ActionError {
                                action_id,
                                error: format!("no plugin found for URN: {urn}"),
                                error_details: Some(ProtocolError::not_found(format!(
                                    "no plugin found for URN: {urn}"
                                ))),
                            },
                        )
                        .await;
                }
            }

            AppMessage::Describe { plugin_name } => {
                let plugins: Vec<_> = if let Some(ref name) = plugin_name {
                    self.plugin_spawner.get_description(name).into_iter().collect()
                } else {
                    self.plugin_spawner.all_descriptions()
                };

                debug!(
                    "app {conn_id} requested descriptions (filter: {:?}, found: {})",
                    plugin_name,
                    plugins.len(),
                );

                let response = AppNotification::DescribeResponse { plugins };
                if let Err(e) = self.send_app_notification(conn_id, response).await {
                    warn!("failed to send DescribeResponse to {conn_id}: {e}");
                }
            }
        }

        Ok(())
    }

    /// Check for timed-out actions and notify the requesting apps/plugins.
    async fn handle_timeouts(&mut self) {
        let timed_out = self.action_tracker.drain_timed_out();
        for action in timed_out {
            warn!(
                "action {} timed out (app: {})",
                action.action_id, action.app_conn_id
            );
            if let Some(plugin_conn) = self.connections.get(&action.plugin_conn_id)
                && plugin_conn
                    .protocol
                    .capabilities
                    .contains(CAP_ACTION_CANCELLATION)
                && let Err(error) = plugin_conn
                    .send_control(&PluginCommand::CancelAction {
                        action_id: action.action_id,
                    })
                    .await
            {
                warn!(
                    "failed to cancel timed-out action {} on plugin {}: {error}",
                    action.action_id, action.plugin_conn_id
                );
            }
            let _ = self
                .send_app_control_notification(
                    action.app_conn_id,
                    AppNotification::ActionError {
                        action_id: action.action_id,
                        error: "action timed out".to_string(),
                        error_details: Some(ProtocolError::timeout("action timed out")),
                    },
                )
                .await;
        }
    }

    /// Retry CanStop for plugins whose retry timer has expired.
    async fn handle_can_stop_retries(&mut self) {
        let now = tokio::time::Instant::now();
        let ready: Vec<String> = self
            .pending_can_stops
            .iter()
            .filter(|(_, p)| p.retry_at <= now)
            .map(|(name, _)| name.clone())
            .collect();

        for name in ready {
            if let Some(pending) = self.pending_can_stops.remove(&name) {
                // Re-check if the plugin still has no subscribers before retrying
                if self.plugin_has_subscribers(&name) {
                    debug!("plugin {name} now has subscribers, cancelling CanStop retry");
                } else if let Some(conn) = self.connections.get(&pending.plugin_conn_id) {
                    debug!("retrying CanStop for plugin {name}");
                    if let Err(e) = conn.send(&PluginCommand::CanStop).await {
                        warn!("failed to send CanStop retry to {name}: {e}");
                    }
                }
            }
        }
    }

    /// Get the entity types a plugin provides from discovery metadata.
    fn entity_types_for_plugin(&self, plugin_name: &str) -> Vec<String> {
        self.plugin_spawner
            .all_plugins()
            .into_iter()
            .find(|(name, _)| name == plugin_name)
            .map(|(_, types)| types)
            .unwrap_or_default()
    }

    /// Notify all connected providers of an entity type about the current subscriber count.
    async fn broadcast_subscriber_count_for_entity_type(&self, entity_type: &str) {
        let count = self.app_registry.subscriber_count(entity_type);

        for (plugin_name, entity_types) in self.plugin_spawner.all_plugins() {
            if !entity_types.iter().any(|et| et == entity_type) {
                continue;
            }

            if let Some(conn_id) = self.plugin_registry.connection_for_plugin(&plugin_name)
                && let Some(conn) = self.connections.get(&conn_id)
                && let Err(e) = conn
                    .send(&PluginCommand::SubscriberCountChanged {
                        entity_type: entity_type.to_string(),
                        count,
                    })
                    .await
            {
                warn!(
                    "failed to send SubscriberCountChanged({entity_type}, {count}) to {plugin_name}: {e}"
                );
            }
        }
    }

    /// Register a connection and queue current demand before any live changes.
    fn register_plugin(&mut self, plugin_name: &str, conn_id: Uuid) {
        self.plugin_registry.register(plugin_name.to_owned(), conn_id);
        self.stopped_plugins.remove(plugin_name);
        let entity_types = self.entity_types_for_plugin(plugin_name);
        let Some(conn) = self.connections.get(&conn_id) else {
            return;
        };

        for entity_type in entity_types {
            let count = self.app_registry.subscriber_count(&entity_type);
            if let Err(e) = conn.send_batch([PluginCommand::SubscriberCountChanged {
                entity_type: entity_type.clone(),
                count,
            }]) {
                warn!(
                    "failed to send initial SubscriberCountChanged({entity_type}, {count}) to {plugin_name}: {e}"
                );
            }
        }
    }

    /// Check if a plugin has any subscribers across all its entity types.
    fn plugin_has_subscribers(&self, plugin_name: &str) -> bool {
        let entity_types = self.entity_types_for_plugin(plugin_name);
        entity_types
            .iter()
            .map(String::as_str)
            // Also cover manually connected/legacy plugins absent from discovery.
            .chain(
                self.entity_cache
                    .values()
                    .filter(|entity| entity.urn.plugin() == plugin_name)
                    .map(|entity| entity.entity_type.as_str()),
            )
            .any(|et| self.app_registry.has_subscribers(et))
    }

    fn forget_unobserved_stale_entities(&mut self, entity_type: &str) {
        if !self.app_registry.has_subscribers(entity_type) {
            self.stale_entities.retain(|urn| urn.entity_type() != entity_type);
        }
    }

    fn providers_for_entity_type(&self, entity_type: &str) -> HashSet<String> {
        // A provider can be idle before its first update or after removing
        // its last entity. Keep the cache fallback for undiscovered plugins.
        self.plugin_spawner
            .all_plugins()
            .into_iter()
            .filter(|(_, types)| types.iter().any(|ty| ty == entity_type))
            .map(|(name, _)| name)
            .chain(
                self.entity_cache
                    .values()
                    .filter(|e| e.entity_type == entity_type)
                    .map(|e| e.urn.plugin().to_string()),
            )
            .collect()
    }

    /// Ask idle providers to stop after the last subscriber leaves.
    async fn check_can_stop_for_entity_type(&mut self, entity_type: &str) {
        for plugin_name in self.providers_for_entity_type(entity_type) {
            // Skip if already pending a CanStop
            if self.pending_can_stops.contains_key(&plugin_name) {
                continue;
            }

            // Check if this plugin has zero subscribers across ALL its entity types
            if !self.plugin_has_subscribers(&plugin_name)
                && let Some(conn_id) = self.plugin_registry.connection_for_plugin(&plugin_name)
            {
                debug!("plugin {plugin_name} has zero subscribers, sending CanStop");
                if let Some(conn) = self.connections.get(&conn_id)
                    && let Err(e) = conn.send(&PluginCommand::CanStop).await
                {
                    warn!("failed to send CanStop to {plugin_name}: {e}");
                }
            }
        }
    }

    /// Clean up all state for a disconnected connection.
    async fn remove_connection(&mut self, conn_id: Uuid) {
        if self.connections.contains_key(&conn_id){for (_,tx) in self.partitions.values(){if tx.send(Event::Disconnected(conn_id,None)).await.is_err(){debug!("partition already stopped");}}}
        let (plugin_name, app_subscriptions) = if let Some(conn) = self.connections.remove(&conn_id)
        {
            match conn.kind {
                ClientKind::Plugin { name } => {
                    info!("plugin {name} disconnected (conn {conn_id})");
                    (Some(name), None)
                }
                ClientKind::App { subscriptions, .. } => (None, Some(subscriptions)),
                ClientKind::Unknown => (None, None),
            }
        } else {
            // A writer failure may have already removed this connection
            // before its reader reports EOF. Cleanup must run only once.
            return;
        };

        // Collect entity info before removing from cache (needed for notifications)
        let mut plugin_entities: Vec<(Urn, String)> = if let Some(ref name) = plugin_name {
            self.entity_cache
                .values()
                .filter(|e| e.urn.plugin() == name.as_str())
                .map(|e| (e.urn.clone(), e.entity_type.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let demand = plugin_name
            .as_deref()
            .is_some_and(|name| self.plugin_has_subscribers(name));

        // Remove cached entities and pending CanStop for disconnected plugin
        if let Some(ref name) = plugin_name {
            self.entity_cache
                .retain(|_, cached| cached.urn.plugin() != name.as_str());
            self.pending_can_stops.remove(name.as_str());
        }

        self.plugin_registry.remove_connection(conn_id);

        // Handle plugin crash detection and restart
        if let Some(ref name) = plugin_name {
            let graceful = self.graceful_stops.remove(name.as_str());
            if graceful {
                self.stopped_plugins.insert(name.clone());
                self.stale_entities.retain(|urn| urn.plugin() != name);
            }
            self.plugin_spawner.mark_disconnected(name);

            if !graceful {
                // Unexpected disconnect: check crash tracker and potentially restart
                let outcome = self.crash_tracker.record_crash(name);

                // A failed replacement may not have published anything. Escalate
                // outstanding stale URNs once, without resending stale on retries.
                match outcome {
                    CrashOutcome::Restart => {
                        for (urn, ty) in &plugin_entities {
                            if self.app_registry.has_subscribers(ty) {
                                self.stale_entities.insert(urn.clone());
                            }
                        }
                    }
                    CrashOutcome::CircuitBroken => {
                        self.stale_entities.retain(|urn| {
                            if urn.plugin() != name {
                                return true;
                            }
                            plugin_entities.push((urn.clone(), urn.entity_type().to_owned()));
                            false
                        });
                    }
                }

                // Notify subscribers about stale/outdated entities
                for (urn, entity_type) in &plugin_entities {
                    let notification = match outcome {
                        CrashOutcome::Restart => AppNotification::EntityStale {
                            urn: urn.clone(),
                            entity_type: Some(entity_type.clone()),
                        },
                        CrashOutcome::CircuitBroken => AppNotification::EntityOutdated {
                            urn: urn.clone(),
                            entity_type: Some(entity_type.clone()),
                        },
                    };
                    let subscribers = self.app_registry.subscribers(entity_type);
                    for app_id in subscribers {
                        if let Err(e) = self
                            .send_app_notification(app_id, notification.clone())
                            .await
                        {
                            warn!("failed to send stale/outdated notification to {app_id}: {e}");
                        }
                    }
                }

                match outcome {
                    CrashOutcome::Restart => {
                        // HostedExited handles in-process backoff. Only restart
                        // the failed process, not other providers of its types.
                        if demand && !self.hosted.contains_key(name) {
                            self.plugin_spawner.restart_disconnected(name);
                        }
                    }
                    CrashOutcome::CircuitBroken => {
                        warn!("plugin {name} crashed too many times, circuit breaker tripped");
                    }
                }
            }
        }

        self.app_registry.remove_connection(conn_id);

        // Only providers that lost demand can have become idle. In particular,
        // disconnecting after Unsubscribe must not repeat its CanStop.
        if let Some(ref subscriptions) = app_subscriptions {
            let mut affected = HashSet::new();
            for entity_type in subscriptions {
                self.forget_unobserved_stale_entities(entity_type);
                self.broadcast_subscriber_count_for_entity_type(entity_type)
                    .await;
                affected.extend(self.providers_for_entity_type(entity_type));
            }

            for name in self.plugin_registry.all_plugin_names() {
                if affected.contains(&name)
                    && !self.pending_can_stops.contains_key(&name)
                    && !self.plugin_has_subscribers(&name)
                    && let Some(plugin_conn_id) = self.plugin_registry.connection_for_plugin(&name)
                {
                    debug!(
                        "plugin {name} has zero subscribers after app disconnect, sending CanStop"
                    );
                    if let Some(conn) = self.connections.get(&plugin_conn_id)
                        && let Err(e) = conn.send(&PluginCommand::CanStop).await
                    {
                        warn!("failed to send CanStop to {name}: {e}");
                    }
                }
            }
        }

        // Resolve actions owned by the disconnected connection. App-owned
        // actions must cancel the plugin task before their tracker entries are
        // removed; otherwise the plugin keeps running with no recipient.
        let app_disconnected = app_subscriptions.is_some();
        if app_disconnected {
            // Send cancellation while the tracker still owns the actions.
            // This ordering lets a plugin observe every app-owned action
            // before the daemon forgets the action metadata.
            for action in self.action_tracker.actions_for_connection(conn_id) {
                if let Some(plugin_conn) = self.connections.get(&action.plugin_conn_id)
                    && plugin_conn
                        .protocol
                        .capabilities
                        .contains(CAP_ACTION_CANCELLATION)
                    && let Err(error) = plugin_conn
                        .send_control(&PluginCommand::CancelAction {
                            action_id: action.action_id,
                        })
                        .await
                {
                    warn!(
                        "failed to cancel action {} after app {} disconnected: {error}",
                        action.action_id, conn_id
                    );
                }
            }
        }

        let orphaned = self.action_tracker.drain_for_connection(conn_id);
        for action in orphaned {
            if !app_disconnected {
                let _ = self
                    .send_app_control_notification(
                        action.app_conn_id,
                        AppNotification::ActionError {
                            action_id: action.action_id,
                            error: "plugin disconnected".to_string(),
                            error_details: Some(ProtocolError::action("plugin disconnected")),
                        },
                    )
                    .await;
            }
        }

        // Emit updated plugin-status for the disconnected plugin
        if let Some(ref name) = plugin_name {
            self.emit_plugin_status(name);
        }
    }

    /// Compute the current lifecycle state of a plugin.
    fn compute_plugin_state(&self, plugin_name: &str) -> PluginState {
        if self.crash_tracker.circuit_broken(plugin_name) {
            PluginState::Failed
        } else if self
            .plugin_registry
            .connection_for_plugin(plugin_name)
            .is_some()
        {
            PluginState::Running
        } else if self.stopped_plugins.contains(plugin_name) {
            PluginState::Stopped
        } else {
            PluginState::Available
        }
    }

    /// Build and broadcast a plugin-status entity for a single plugin.
    fn emit_plugin_status(&self, plugin_name: &str) {
        let state = self.compute_plugin_state(plugin_name);
        let entity_types: Vec<String> = self
            .plugin_spawner
            .all_plugins()
            .into_iter()
            .find(|(name, _)| name == plugin_name)
            .map(|(_, types)| types)
            .unwrap_or_default();

        let status = PluginStatus {
            name: plugin_name.to_string(),
            state,
            entity_types,
        };

        let urn = Urn::new("waft", plugin_entity::ENTITY_TYPE, plugin_name);
        let data = match serde_json::to_value(&status) {
            Ok(d) => d,
            Err(e) => {
                error!("failed to serialize plugin-status for {plugin_name}: {e}");
                return;
            }
        };

        let notification = AppNotification::EntityUpdated {
            urn,
            entity_type: Some(plugin_entity::ENTITY_TYPE.to_string()),
            data,
        };

        let subscribers = self.app_registry.subscribers(plugin_entity::ENTITY_TYPE);
        for app_id in subscribers {
            if let Some(conn) = self.connections.get(&app_id)
                && let Err(e) = conn.send_batch([self.adapt_app_notification(app_id, notification.clone())])
            {
                warn!("failed to send plugin-status to {app_id}: {e}");
            }
        }
    }

    /// Meta-entities are computed rather than cached. Both Subscribe and
    /// Status must see the same lifecycle states and negotiated entity types.
    fn plugin_status_snapshot(&self, app_conn_id: Uuid) -> impl Iterator<Item = AppNotification> {
        let omit_type = self.connection_supports_derived_entity_type(app_conn_id);
        let plugins = self.plugin_spawner.all_plugins();
        plugins.into_iter().filter_map(move |(plugin_name, entity_types)| {
            let state = self.compute_plugin_state(&plugin_name);
            let status = PluginStatus {
                name: plugin_name.clone(),
                state,
                entity_types,
            };

            let urn = Urn::new("waft", plugin_entity::ENTITY_TYPE, &plugin_name);
            let data = match serde_json::to_value(&status) {
                Ok(d) => d,
                Err(e) => {
                    error!("failed to serialize plugin-status for {plugin_name}: {e}");
                    return None;
                }
            };

            Some(AppNotification::EntityUpdated {
                urn,
                entity_type: (!omit_type).then(|| plugin_entity::ENTITY_TYPE.to_owned()),
                data,
            })
        })
    }

    async fn emit_all_plugin_statuses_to(&self, app_conn_id: Uuid) {
        for notification in self.plugin_status_snapshot(app_conn_id) {
            if let Err(e) = self.send_app_notification(app_conn_id, notification).await {
                warn!("failed to send plugin-status to {app_conn_id}: {e}");
                break;
            }
        }
    }
}

#[cfg(test)]
mod spock;

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use tokio::io::AsyncReadExt;
    use tokio::net::UnixStream;

    async fn test_daemon() -> WaftDaemon {
        let socket_dir = TempDir::new().expect("tempdir");
        let socket_path = socket_dir.path().join("daemon.sock");
        let daemon = WaftDaemon::new(&socket_path).expect("daemon");
        std::mem::forget(socket_dir);
        daemon
    }

    pub(super) async fn read_notification(stream: &mut UnixStream) -> AppNotification {
        let mut len_bytes = [0u8; 4];
        stream.read_exact(&mut len_bytes).await.expect("length");
        let len = u32::from_be_bytes(len_bytes) as usize;
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).await.expect("payload");
        serde_json::from_slice(&payload).expect("notification")
    }

    #[tokio::test]
    async fn blocked_snapshot_writer_does_not_block_other_clients() {
        let mut daemon = test_daemon().await;
        for i in 0..100 {
            let urn = Urn::new("test", "large", &i.to_string());
            daemon.entity_cache.insert(
                urn.to_string(),
                CachedEntity {
                    urn,
                    entity_type: "large".into(),
                    data: serde_json::json!({"payload": "x".repeat(64 * 1024)}),
                },
            );
        }
        let (_slow_client, server) = UnixStream::pair().expect("slow pair");
        let (mut conn, _read_half) = Connection::new(server);
        let slow_id = conn.id;
        conn.kind = ClientKind::App {
            subscriptions: Default::default(),
            in_flight_status: Default::default(),
        };
        daemon.connections.insert(slow_id, conn);
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            daemon.handle_app_message(
                slow_id,
                AppMessage::Status {
                    entity_type: "large".into(),
                },
            ),
        )
        .await
        .expect("snapshot must only enqueue")
        .expect("status");

        let (mut client, server) = UnixStream::pair().expect("healthy pair");
        let (mut conn, _read_half) = Connection::new(server);
        let id = conn.id;
        conn.kind = ClientKind::App {
            subscriptions: Default::default(),
            in_flight_status: Default::default(),
        };
        daemon.connections.insert(id, conn);
        daemon
            .handle_app_message(
                id,
                AppMessage::Status {
                    entity_type: "empty".into(),
                },
            )
            .await
            .expect("empty status");
        assert!(matches!(
            tokio::time::timeout(
                std::time::Duration::from_secs(1),
                read_notification(&mut client)
            )
            .await
            .expect("healthy client deadline"),
            AppNotification::StatusComplete { .. }
        ));
    }

    #[tokio::test]
    async fn duplicate_in_flight_status_returns_protocol_error() {
        let mut daemon = test_daemon().await;
        let (client, server) = UnixStream::pair().expect("pair");
        let (mut conn, _read_half) = Connection::new(server);
        let conn_id = conn.id;
        conn.kind = ClientKind::App {
            subscriptions: Default::default(),
            in_flight_status: HashSet::from(["clock".to_string()]),
        };
        daemon.connections.insert(conn_id, conn);

        daemon
            .handle_app_message(
                conn_id,
                AppMessage::Status {
                    entity_type: "clock".to_string(),
                },
            )
            .await
            .expect("status handled");

        let mut client = client;
        match read_notification(&mut client).await {
            AppNotification::ProtocolError { error } => {
                assert_eq!(error.code, "protocol.validation");
                assert!(error.message.contains("duplicate in-flight Status request"));
            }
            other => panic!("expected ProtocolError, got: {other:?}"),
        }
    }
}
