//! Idle monitoring via the `ext_idle_notify_v1` Wayland protocol.
//!
//! Runs a dedicated thread with its own Wayland connection. Sends
//! [`IdleEvent`]s through a flume channel; the threshold can be changed at
//! runtime via the command channel (destroys and re-arms the notification).
//!
//! Note: compositors do not re-send `Idled` for a seat that is already idle
//! when the notification registers, so callers must seed the initial idle
//! state from elsewhere (logind `IdleHint`).

// The libc::poll call below is unavoidably unsafe FFI; the fd comes from the
// Wayland read guard and the pollfd struct is fully initialized locally.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::os::unix::io::AsRawFd;

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};

/// Commands into the idle monitor thread.
#[derive(Debug)]
pub enum IdleCommand {
    /// Change the idle threshold (seconds) and re-arm the notification.
    SetThreshold(u64),
}

/// Idle transitions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IdleEvent {
    /// No input for the threshold duration.
    Idled,
    /// Input resumed.
    Resumed,
}

#[derive(Default)]
struct IdleState {
    seat: Option<wl_seat::WlSeat>,
    notifier: Option<wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1>,
    notification: Option<wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::ExtIdleNotificationV1>,
    event_tx: Option<flume::Sender<IdleEvent>>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for IdleState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "ext_idle_notifier_v1" => {
                    state.notifier =
                        Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind(name, version.min(1), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for IdleState {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1, ()> for IdleState {
    fn event(
        _: &mut Self,
        _: &wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1,
        _: wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::ExtIdleNotificationV1, ()> for IdleState {
    fn event(
        state: &mut Self,
        _: &wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::ExtIdleNotificationV1,
        event: wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::Event as IdleEventMsg;
        let Some(tx) = &state.event_tx else {
            return;
        };
        let out = match event {
            IdleEventMsg::Idled => IdleEvent::Idled,
            IdleEventMsg::Resumed => IdleEvent::Resumed,
            _ => return,
        };
        log::debug!("[activity/idle] {out:?}");
        let _ = tx.send(out);
    }
}

/// Spawn the idle monitor thread.
///
/// Returns a command sender (threshold changes) and an event receiver. The
/// thread exits when both handles are dropped.
pub fn spawn_idle_monitor(
    initial_threshold_s: u64,
) -> (flume::Sender<IdleCommand>, flume::Receiver<IdleEvent>) {
    let (cmd_tx, cmd_rx) = flume::unbounded::<IdleCommand>();
    let (event_tx, event_rx) = flume::unbounded::<IdleEvent>();

    std::thread::Builder::new()
        .name("activity-idle".into())
        .spawn(move || {
            if let Err(e) = run_idle_loop(initial_threshold_s, &cmd_rx, &event_tx) {
                log::error!("[activity/idle] loop failed: {e}");
            }
        })
        .expect("spawn idle thread");

    (cmd_tx, event_rx)
}

fn arm_notification(
    state: &IdleState,
    qh: &QueueHandle<IdleState>,
    threshold_s: u64,
) -> Option<wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::ExtIdleNotificationV1> {
    let notifier = state.notifier.as_ref()?;
    let seat = state.seat.as_ref()?;
    let ms = (threshold_s.saturating_mul(1000)).min(u32::MAX as u64) as u32;
    Some(notifier.get_idle_notification(ms, seat, qh, ()))
}

fn run_idle_loop(
    initial_threshold_s: u64,
    cmd_rx: &flume::Receiver<IdleCommand>,
    event_tx: &flume::Sender<IdleEvent>,
) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue::<IdleState>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());

    let state = RefCell::new(IdleState {
        event_tx: Some(event_tx.clone()),
        ..IdleState::default()
    });
    queue.roundtrip(&mut state.borrow_mut())?;

    {
        let mut st = state.borrow_mut();
        if st.notifier.is_none() || st.seat.is_none() {
            anyhow::bail!("compositor does not advertise ext_idle_notifier_v1 or no seat");
        }
        if let Some(notification) = arm_notification(&st, &qh, initial_threshold_s) {
            st.notification.replace(notification);
        }
    }
    log::info!("[activity/idle] monitoring with {initial_threshold_s}s threshold");

    loop {
        // Threshold changes?
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                IdleCommand::SetThreshold(secs) => {
                    let mut st = state.borrow_mut();
                    st.notification.take(); // drop = destroy
                    if let Some(notification) = arm_notification(&st, &qh, secs) {
                        st.notification.replace(notification);
                        log::info!("[activity/idle] re-armed with {secs}s threshold");
                    }
                }
            }
        }

        // Sleep until Wayland messages arrive (event boundary, no polling).
        // The read guard must exist before polling per the backend docs.
        let Some(guard) = conn.prepare_read() else {
            // Events already queued - dispatch immediately.
            queue.dispatch_pending(&mut state.borrow_mut())?;
            continue;
        };
        let fd = guard.connection_fd().as_raw_fd();
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, 300) };
        if ready <= 0 {
            // Timeout: loop back to check commands; drop cancels the read.
            continue;
        }
        guard.read()?;
        queue.dispatch_pending(&mut state.borrow_mut())?;

        if cmd_rx.is_disconnected() {
            return Ok(());
        }
    }
}
