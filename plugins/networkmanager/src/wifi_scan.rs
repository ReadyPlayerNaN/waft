//! WiFi scan background task using pure D-Bus.

use std::sync::{Arc, Mutex as StdMutex};

use log::{debug, error, info, warn};
use waft_plugin::{EntityNotifier, lock_or_recover};
use zbus::Connection;

use crate::nmrs_adapter;
use crate::state::NmState;

/// Background task: handles WiFi scanning via D-Bus.
/// Receives scan requests via channel and updates shared state.
pub async fn wifi_scan_task(
    mut scan_rx: tokio::sync::mpsc::Receiver<()>,
    _conn: Connection,
    nm: nmrs::NetworkManager,
    state: Arc<StdMutex<NmState>>,
    notifier: EntityNotifier,
) {
    while let Some(()) = scan_rx.recv().await {
        debug!("[nm] WiFi scan requested");

        // Read adapter paths and set scanning state
        let (interfaces, scan_revision): (Vec<String>, u64) = {
            let mut st = lock_or_recover(&state);
            for adapter in &mut st.wifi_adapters {
                adapter.scanning = true;
            }
            st.wifi_revision = st.wifi_revision.wrapping_add(1);
            (
                st.wifi_adapters
                    .iter()
                    .map(|a| a.interface_name.clone())
                    .collect(),
                st.wifi_revision,
            )
        };
        notifier.notify();

        match nmrs_adapter::scan_by_interface(&nm, &interfaces).await {
            Ok(networks) => {
                info!("[nm] WiFi scan completed on {} interfaces", networks.len());

                let mut st = lock_or_recover(&state);
                complete_scan(&mut st, scan_revision, networks);
            }
            Err(e) => {
                error!("[nm] WiFi scan failed: {e}");
                let mut st = lock_or_recover(&state);
                for adapter in &mut st.wifi_adapters {
                    adapter.scanning = false;
                }
                st.wifi_revision = st.wifi_revision.wrapping_add(1);
            }
        }

        notifier.notify();
    }

    warn!("[nm] WiFi scan task stopped");
}

fn complete_scan(st: &mut NmState, scan_revision: u64, mut scans: nmrs_adapter::WifiScans) {
    let scan_was_interrupted = st.wifi_revision != scan_revision;
    for adapter in &mut st.wifi_adapters {
        adapter.scanning = false;
        if !adapter.enabled {
            continue;
        }
        // Scan visibility is not authoritative for connection state. A hidden
        // or temporarily absent AP still needs a connected child entity.
        let Some(networks) = scans.remove(&adapter.interface_name) else {
            // No result for this interface (failed query or hotplug).
            continue;
        };
        let mut rows = nmrs_adapter::strongest_per_ssid(networks);
        if let Some(ssid) = &adapter.active_ssid
            && let Some(active) = adapter.access_points.iter().find(|ap| &ap.ssid == ssid)
        {
            match rows.iter_mut().find(|ap| &ap.ssid == ssid) {
                None => rows.push(active.clone()),
                Some(row) if scan_was_interrupted => *row = active.clone(),
                Some(_) => {}
            }
        }
        adapter.access_points = rows;
    }
    st.wifi_revision = st.wifi_revision.wrapping_add(1);
}

#[cfg(test)]
mod spock;
