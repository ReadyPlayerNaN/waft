//! VPN page: lists VPN connections with connect/disconnect actions.
//!
//! Smart container over the `vpn` entity type. Rows reuse the generic
//! connection row (name + active state + action button); the daemon-side
//! subscription set is derived from this page's store registration.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::entity::network::{Vpn, VpnState, VPN_ENTITY_TYPE};
use waft_protocol::Urn;

use crate::i18n::t;
use crate::search_index::SearchIndex;
use crate::subscription::subscribe_entities;
use crate::wired::connection_row::{ConnectionRowOutput, ConnectionRowProps, WiredConnectionRow};

pub struct VpnPage {
    pub root: gtk::Box,
}

struct VpnPageState {
    group: adw::PreferencesGroup,
    rows: HashMap<String, WiredConnectionRow>,
}

impl VpnPage {
    pub fn new(
        entity_store: &Rc<EntityStore>,
        action_callback: &EntityActionCallback,
        search_index: &Rc<RefCell<SearchIndex>>,
    ) -> Self {
        let root = crate::page_layout::page_root();

        let group = adw::PreferencesGroup::builder().title(t("settings-vpn")).build();
        root.append(&group);

        {
            let mut idx = search_index.borrow_mut();
            idx.backfill_widget("vpn", &t("settings-vpn"), None, Some(&group));
        }

        let state = Rc::new(RefCell::new(VpnPageState {
            group,
            rows: HashMap::new(),
        }));

        subscribe_entities::<Vpn, _>(entity_store, VPN_ENTITY_TYPE, {
            let state = state.clone();
            let cb = action_callback.clone();
            move |vpns| {
                Self::reconcile(&state, &vpns, &cb);
            }
        });

        Self { root }
    }

    fn reconcile(
        state: &Rc<RefCell<VpnPageState>>,
        vpns: &[(Urn, Vpn)],
        action_callback: &EntityActionCallback,
    ) {
        let mut st = state.borrow_mut();

        // Stable ordering: sort by name, then URN as tie-breaker.
        let mut ordered: Vec<&(Urn, Vpn)> = vpns.iter().collect();
        ordered.sort_by(|(ua, a), (ub, b)| (a.name.as_str(), ua.as_str()).cmp(&(b.name.as_str(), ub.as_str())));

        // Remove rows for VPNs no longer present.
        let seen: std::collections::HashSet<String> =
            ordered.iter().map(|(urn, _)| urn.as_str().to_string()).collect();
        let to_remove: Vec<String> = st
            .rows
            .keys()
            .filter(|k| !seen.contains(*k))
            .cloned()
            .collect();
        for key in to_remove {
            if let Some(row) = st.rows.remove(&key) {
                st.group.remove(&row.widget());
            }
        }

        if ordered.is_empty() {
            st.group.set_description(Some(&t("vpn-none")));
        } else {
            st.group.set_description(None::<&str>);
        }

        for (urn, vpn) in ordered {
            let urn_str = urn.as_str().to_string();
            let active = vpn.state == VpnState::Connected;
            if let Some(row) = st.rows.get_mut(&urn_str) {
                row.update(&ConnectionRowProps {
                    name: vpn.name.clone(),
                    active,
                });
            } else {
                let row = WiredConnectionRow::build(&ConnectionRowProps {
                    name: vpn.name.clone(),
                    active,
                });
                let row_urn = urn.clone();
                let cb = action_callback.clone();
                row.connect_output(move |output| {
                    let action = match output {
                        ConnectionRowOutput::Activate => "connect",
                        ConnectionRowOutput::Deactivate => "disconnect",
                    };
                    cb(row_urn.clone(), action.to_string(), serde_json::Value::Null);
                });
                st.group.add(&row.widget());
                st.rows.insert(urn_str.clone(), row);
            }

            let row = st
                .rows
                .get(&urn_str)
                .expect("vpn row exists after insert/update");
            let subtitle = match vpn.state {
                VpnState::Connected => t("wired-connected"),
                VpnState::Connecting => t("vpn-connecting"),
                VpnState::Disconnecting => t("vpn-disconnecting"),
                VpnState::Disconnected => String::new(),
            };
            row.root.set_subtitle(&subtitle);
        }
    }
}
