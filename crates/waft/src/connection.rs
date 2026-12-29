use std::collections::{HashSet, VecDeque};

use log::{debug, trace};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::mpsc;
use uuid::Uuid;
use waft_protocol::{CAP_ACTION_CANCELLATION, CAP_DERIVED_ENTITY_TYPE, PluginCommand};

/// Maximum allowed message size (10 MB), matching waft_protocol::transport.
const MAX_FRAME_SIZE: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct ProtocolState {
    pub legacy: bool,
    pub session:Option<waft_protocol::graphical_session::GraphicalSession>,
    pub negotiated_version: Option<u32>,
    pub implementation: Option<String>,
    pub capabilities: HashSet<String>,
}

impl ProtocolState {
    pub fn legacy() -> Self {
        Self {
            legacy: true,
            ..Self::default()
        }
    }

    pub fn supports_derived_entity_type(&self) -> bool {
        self.capabilities.contains(CAP_DERIVED_ENTITY_TYPE)
    }
}

/// What kind of client is connected.
pub enum ClientKind {
    /// First message not yet received.
    Unknown,
    /// A plugin that provides entities.
    Plugin { name: String },
    /// An app that subscribes to entity types.
    App {
        subscriptions: HashSet<String>,
        in_flight_status: HashSet<String>,
    },
}

/// A connected client (app or plugin) with async send/receive.
pub struct Connection {
    pub id: Uuid,
    pub kind: ClientKind,
    pub protocol: ProtocolState,
    // A snapshot is one ordered batch, not one queue slot per entity.
    tx: mpsc::Sender<VecDeque<Vec<u8>>>,
    control_tx: mpsc::Sender<Vec<u8>>,
    /// For in-process hosted plugins: direct command channel into the
    /// hosted runtime. `tx`/`control_tx` and the socket write pump are
    /// unused for these connections.
    in_process_tx: Option<mpsc::Sender<PluginCommand>>,
}

impl Connection {
    /// Accept a new connection, spawning a background write task.
    pub fn new(stream: UnixStream) -> (Self, ReadHalf) {
        let id = Uuid::new_v4();
        let (read_half, write_half) = stream.into_split();
        let (tx, rx) = mpsc::channel(64);
        let (control_tx, control_rx) = mpsc::channel(64);

        tokio::spawn(write_loop(id, write_half, control_rx, rx));

        let conn = Connection {
            id,
            kind: ClientKind::Unknown,
            protocol: ProtocolState::default(),
            tx,
            control_tx,
            in_process_tx: None,
        };

        (
            conn,
            ReadHalf {
                id,
                reader: read_half,
            },
        )
    }

    /// A connection to an in-process hosted plugin: messages travel over
    /// an in-memory command channel instead of a socket. Identified as a
    /// legacy plugin (its first message is the initial entity snapshot).
    pub fn in_process(id: Uuid, kind: ClientKind, cmd_tx: mpsc::Sender<PluginCommand>) -> Self {
        let (tx, _unused_rx) = mpsc::channel(1);
        let (control_tx, _unused_control_rx) = mpsc::channel(1);
        Connection {
            id,
            kind,
            // Hosted runtimes implement CancelAction but never negotiate
            // capabilities over a socket. Keep legacy entity framing.
            protocol: ProtocolState {
                capabilities: HashSet::from([CAP_ACTION_CANCELLATION.to_owned()]),
                ..ProtocolState::legacy()
            },
            tx,
            control_tx,
            in_process_tx: Some(cmd_tx),
        }
    }

    /// Independent subscription state for a compositor partition; replies use the
    /// original client's ordered writer, not a second socket or daemon process.
    pub(crate) fn session_view(&self)->Self{Self{id:self.id,kind:ClientKind::App{subscriptions:Default::default(),in_flight_status:Default::default()},protocol:self.protocol.clone(),tx:self.tx.clone(),control_tx:self.control_tx.clone(),in_process_tx:None}}

    /// Queue a serialized message to send to this client.
    pub async fn send<T: Serialize>(&self, msg: &T) -> Result<(), ConnectionError> {
        self.send_batch(std::iter::once(msg))
    }

    /// Queue an atomic snapshot followed by its completion marker. The socket
    /// writer streams the batch without blocking the daemon or letting later
    /// live updates overtake older snapshot values.
    pub(crate) fn send_batch<T: Serialize>(
        &self,
        messages: impl IntoIterator<Item = T>,
    ) -> Result<(), ConnectionError> {
        if let Some(cmd_tx) = &self.in_process_tx {
            for msg in messages {
                forward_in_process(&msg, cmd_tx)?;
            }
            return Ok(());
        }
        let frames = messages
            .into_iter()
            .map(encode_frame)
            .collect::<Result<VecDeque<_>, _>>()?;
        if frames.is_empty() {
            return Ok(());
        }
        self.tx
            .try_send(frames)
            .map_err(|error| queue_error(&error))
    }

    /// Send a control-plane command through the priority queue. Cancellation
    /// and shutdown commands must not wait behind bulk entity updates.
    pub async fn send_control<T: Serialize>(&self, msg: &T) -> Result<(), ConnectionError> {
        if let Some(cmd_tx) = &self.in_process_tx {
            return forward_in_process(msg, cmd_tx);
        }
        self.control_tx
            .try_send(encode_frame(msg)?)
            .map_err(|error| queue_error(&error))
    }
}

/// Deliver one daemon-to-plugin command to an in-process hosted runtime.
fn forward_in_process<T: Serialize>(
    msg: &T,
    cmd_tx: &mpsc::Sender<PluginCommand>,
) -> Result<(), ConnectionError> {
    let payload = serde_json::to_vec(msg)?;
    let cmd: PluginCommand = serde_json::from_slice(&payload)?;
    cmd_tx.try_send(cmd).map_err(|error| queue_error(&error))
}

fn encode_frame(msg: impl Serialize) -> Result<Vec<u8>, ConnectionError> {
    let payload = serde_json::to_vec(&msg)?;
    let len = payload.len() as u32;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

fn queue_error<T>(error: &mpsc::error::TrySendError<T>) -> ConnectionError {
    match error {
        mpsc::error::TrySendError::Full(_) => ConnectionError::Backpressure,
        mpsc::error::TrySendError::Closed(_) => ConnectionError::Closed,
    }
}

async fn next_frame(
    pending: &mut VecDeque<Vec<u8>>,
    rx: &mut mpsc::Receiver<VecDeque<Vec<u8>>>,
) -> Option<Vec<u8>> {
    if pending.is_empty() {
        *pending = rx.recv().await?;
    }
    pending.pop_front()
}

/// The read half of a connection, used to receive messages.
pub struct ReadHalf {
    pub id: Uuid,
    reader: tokio::net::unix::OwnedReadHalf,
}

impl ReadHalf {
    /// Read one length-prefixed message. Returns `None` on clean disconnect.
    pub async fn read_message(&mut self) -> Result<Option<Vec<u8>>, ConnectionError> {
        // Read 4-byte length prefix
        let mut len_bytes = [0u8; 4];
        match self.reader.read_exact(&mut len_bytes).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(ConnectionError::Io(e)),
        }

        let len = u32::from_be_bytes(len_bytes) as usize;
        if len > MAX_FRAME_SIZE {
            return Err(ConnectionError::FrameTooLarge(len));
        }

        let mut payload = vec![0u8; len];
        self.reader.read_exact(&mut payload).await?;

        Ok(Some(payload))
    }
}

/// Background task that writes queued frames to the socket.
async fn write_loop(
    conn_id: Uuid,
    mut writer: OwnedWriteHalf,
    mut control_rx: mpsc::Receiver<Vec<u8>>,
    mut rx: mpsc::Receiver<VecDeque<Vec<u8>>>,
) {
    let mut pending = VecDeque::new();
    let mut control_open = true;
    loop {
        let mut control_closed = false;
        let frame = if control_open {
            tokio::select! {
                biased;
                frame = control_rx.recv() => match frame {
                    Some(frame) => Some(frame),
                    None => {
                        control_open = false;
                        control_closed = true;
                        None
                    }
                },
                frame = next_frame(&mut pending, &mut rx) => frame,
            }
        } else {
            next_frame(&mut pending, &mut rx).await
        };
        if control_closed {
            continue;
        }
        let Some(frame) = frame else {
            break;
        };
        if let Err(e) = writer.write_all(&frame).await {
            debug!("write error for connection {conn_id}: {e}");
            break;
        }
    }
    trace!("write loop exited for connection {conn_id}");
}

/// Errors from connection I/O.
#[derive(Debug)]
pub enum ConnectionError {
    Io(std::io::Error),
    Serialization(serde_json::Error),
    FrameTooLarge(usize),
    Closed,
    Backpressure,
}

impl std::fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectionError::Io(e) => write!(f, "I/O error: {e}"),
            ConnectionError::Serialization(e) => write!(f, "serialization error: {e}"),
            ConnectionError::FrameTooLarge(size) => {
                write!(f, "frame too large: {size} bytes (max: {MAX_FRAME_SIZE})")
            }
            ConnectionError::Closed => write!(f, "connection closed"),
            ConnectionError::Backpressure => write!(f, "connection output queue full"),
        }
    }
}

impl std::error::Error for ConnectionError {}

impl From<std::io::Error> for ConnectionError {
    fn from(e: std::io::Error) -> Self {
        ConnectionError::Io(e)
    }
}

impl From<serde_json::Error> for ConnectionError {
    fn from(e: serde_json::Error) -> Self {
        ConnectionError::Serialization(e)
    }
}
