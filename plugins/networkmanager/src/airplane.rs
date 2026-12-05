//! Airplane-mode aggregation via nmrs.
//!
//! nmrs combines NetworkManager (Wi-Fi, WWAN), BlueZ (adapter power), and
//! kernel rfkill into a single snapshot. This module maps that snapshot to
//! the `airplane-mode` protocol entity, applies enable/disable actions, and
//! refreshes the cached aggregate after radio state changes.
//!
//! Hardware kill-switch flips that produce no NM/BlueZ D-Bus signal are not
//! observed directly; rfkill is re-read on every aggregation, so the state
//! self-corrects on the next radio event or action.

use std::sync::{Arc, Mutex as StdMutex};

use anyhow::Result;
use log::{debug, warn};
use waft_plugin::entity::network::{AirplaneMode, RadioState};
use waft_plugin::lock_or_recover;

use crate::state::NmState;

/// Convert an nmrs aggregate snapshot to the protocol entity.
pub fn to_entity(snapshot: &nmrs::AirplaneModeState) -> AirplaneMode {
    let radio = |r: &nmrs::RadioState| RadioState {
        enabled: r.enabled,
        hardware_enabled: r.hardware_enabled,
        present: r.present,
    };
    AirplaneMode {
        enabled: snapshot.is_airplane_mode(),
        any_hardware_killed: snapshot.any_hardware_killed(),
        wifi: radio(&snapshot.wifi),
        wwan: radio(&snapshot.wwan),
        bluetooth: radio(&snapshot.bluetooth),
    }
}

/// Read the aggregate state from NM/BlueZ/rfkill and update the cache.
///
/// Returns `true` when the cached entity changed. Read failures keep the
/// previous cache and only log: airplane mode is an aggregate view and must
/// not destabilize the plugin.
pub async fn refresh(nm: &nmrs::NetworkManager, state: &Arc<StdMutex<NmState>>) -> bool {
    let entity = match nm.airplane_mode_state().await {
        Ok(snapshot) => to_entity(&snapshot),
        Err(e) => {
            warn!("[nm] Failed to read airplane-mode state: {e}");
            return false;
        }
    };

    let mut st = lock_or_recover(state);
    let changed = st.airplane.as_ref() != Some(&entity);
    if changed {
        debug!(
            "[nm] airplane-mode now {} (hw-killed={})",
            entity.enabled, entity.any_hardware_killed
        );
        st.airplane = Some(entity);
    }
    changed
}

/// Apply airplane mode, then re-read the authoritative aggregate state.
pub async fn set(
    nm: &nmrs::NetworkManager,
    state: &Arc<StdMutex<NmState>>,
    enabled: bool,
) -> Result<()> {
    nm.set_airplane_mode(enabled).await?;
    refresh(nm, state).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(wifi: nmrs::RadioState, wwan: nmrs::RadioState, bt: nmrs::RadioState) -> nmrs::AirplaneModeState {
        nmrs::AirplaneModeState::new(wifi, wwan, bt)
    }

    #[test]
    fn all_present_radios_disabled_is_airplane_mode() {
        let s = snapshot(
            nmrs::RadioState::with_presence(false, true, true),
            nmrs::RadioState::with_presence(false, true, false),
            nmrs::RadioState::with_presence(false, true, true),
        );
        let entity = to_entity(&s);
        assert!(entity.enabled);
        assert!(!entity.any_hardware_killed);
        assert!(entity.wifi.present);
        assert!(!entity.wwan.present);
        assert!(!entity.bluetooth.enabled);
    }

    #[test]
    fn any_present_radio_enabled_is_not_airplane_mode() {
        let s = snapshot(
            nmrs::RadioState::with_presence(true, true, true),
            nmrs::RadioState::with_presence(false, true, false),
            nmrs::RadioState::with_presence(false, true, true),
        );
        assert!(!to_entity(&s).enabled);
    }

    #[test]
    fn hardware_kill_is_reported() {
        let s = snapshot(
            nmrs::RadioState::with_presence(false, false, true),
            nmrs::RadioState::with_presence(false, true, false),
            nmrs::RadioState::with_presence(false, true, false),
        );
        let entity = to_entity(&s);
        assert!(entity.enabled);
        assert!(entity.any_hardware_killed);
        assert!(!entity.wifi.hardware_enabled);
    }

    #[test]
    fn no_present_radios_is_not_airplane_mode() {
        let s = snapshot(
            nmrs::RadioState::with_presence(true, true, false),
            nmrs::RadioState::with_presence(true, true, false),
            nmrs::RadioState::with_presence(true, true, false),
        );
        assert!(!to_entity(&s).enabled);
    }
}
