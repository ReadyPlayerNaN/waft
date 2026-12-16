//! In-process hosting of built-in plugins.
//!
//! A hosted plugin runs as a supervised task inside the daemon process with
//! a virtual daemon connection (see [`crate::connection::Connection::in_process`]):
//! messages travel over in-memory channels using the same `PluginMessage` /
//! `PluginCommand` protocol as socket plugins, so routing, action tracking,
//! manifests and plugin-status behave identically.
//!
//! Panic containment is the point of the design: a plugin panic only kills
//! the hosted runtime task. The monitor below reports the exit to the
//! daemon's main loop (`Event::HostedExited`), which tears the virtual
//! connection down and rebuilds the plugin after a backoff — the process
//! never dies from plugin code.

use std::time::{Duration, Instant};

use log::{error, info, warn};
use tokio::sync::mpsc;
use uuid::Uuid;
use waft_plugin::{EntityNotifier, PluginCommand, PluginMessage};
use waft_plugin_basics::BuiltinEntry;

use crate::daemon::Event;

/// Exponential restart backoff for hosted runtimes.
///
/// A crash loop slows down to one restart per [`HostedBackoff::MAX`]; a
/// runtime that lived longer than [`HostedBackoff::RESET_AFTER`] resets the
/// schedule, so an unrelated fresh bug starts a fresh schedule.
#[derive(Default)]
pub(crate) struct HostedBackoff {
    attempt: u32,
}

impl HostedBackoff {
    const BASE: Duration = Duration::from_secs(1);
    const MAX: Duration = Duration::from_secs(30);
    const RESET_AFTER: Duration = Duration::from_secs(60);

    /// Return the delay before the next restart, given how long the
    /// previous runtime lived. Advances the schedule.
    pub(crate) fn next(&mut self, lived: Duration) -> Duration {
        if lived >= Self::RESET_AFTER {
            self.attempt = 0;
        }
        let delay = Self::BASE * (1u32 << self.attempt.min(5));
        self.attempt = self.attempt.saturating_add(1);
        delay.min(Self::MAX)
    }
}

/// Run one hosted runtime attempt: build the plugin, wire its outbound
/// messages into the daemon's event queue, and report how it ended.
///
/// One call = one runtime lifetime. Rebuilding after a failure is the main
/// loop's job (`start_hosted_plugin`), so all daemon state mutations stay
/// in the single-threaded event loop.
pub(crate) async fn host_monitor(
    name: String,
    conn_id: Uuid,
    build: BuiltinEntry,
    cmd_rx: mpsc::Receiver<PluginCommand>,
    event_tx: mpsc::Sender<Event>,
) {
    let (notifier, notifier_rx) = EntityNotifier::new_pair();
    // Keepalive held for the WHOLE runtime lifetime (same pattern as the
    // single-plugin runner): a hosted plugin that ignores the notifier must
    // not tear down its notifier_rx, which would end the runtime before its
    // initial publication even leaves the outbound channel.
    let _keepalive = notifier.clone();

    let started = Instant::now();
    let plugin = match (build.build)(notifier).await {
        Ok(plugin) => plugin,
        Err(e) => {
            error!("[{name}] hosted plugin build failed: {e}");
            report_exit(&event_tx, &name, conn_id, started.elapsed(), Some(format!("build failed: {e}"))).await;
            return;
        }
    };
    info!("[{name}] hosted plugin built, runtime starting (conn {conn_id})");

    // Outbound channel: hosted runtime PluginMessages -> daemon event queue.
    let (out_tx, mut out_rx) = mpsc::channel::<PluginMessage>(64);
    let pump_tx = event_tx.clone();
    let pump = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let bytes = match serde_json::to_vec(&msg) {
                Ok(bytes) => bytes,
                Err(e) => {
                    warn!("failed to serialize hosted plugin message: {e}");
                    continue;
                }
            };
            if pump_tx.send(Event::Message(conn_id, bytes)).await.is_err() {
                break;
            }
        }
    });

    let runtime = tokio::spawn(waft_plugin::runtime::run_in_process(
        name.clone(),
        plugin,
        notifier_rx,
        cmd_rx,
        out_tx,
    ));

    let reason = match runtime.await {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(format!("runtime error: {e}")),
        Err(join_err) if join_err.is_panic() => Some(format!("panicked: {join_err}")),
        Err(join_err) => Some(format!("cancelled: {join_err}")),
    };
    if let Some(ref reason) = reason {
        error!("[{name}] hosted runtime failed after {:?}: {reason}", started.elapsed());
    }

    // The runtime owned `out_tx`; dropping it on exit closes the outbound
    // channel, so awaiting the pump drains the runtime's last messages
    // before the daemon is told about the exit.
    let _ = pump.await;

    report_exit(&event_tx, &name, conn_id, started.elapsed(), reason).await;
}

async fn report_exit(
    event_tx: &mpsc::Sender<Event>,
    name: &str,
    conn_id: Uuid,
    lived: Duration,
    reason: Option<String>,
) {
    let _ = event_tx
        .send(Event::HostedExited {
            name: name.to_string(),
            conn_id,
            lived,
            reason,
        })
        .await;
}
