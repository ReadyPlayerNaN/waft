//! VPN page: lists VPN connections with connect/disconnect/remove actions and
//! profile import.
//!
//! Smart container over the `vpn` and `vpn-manager` entity types. The manager
//! singleton hosts the `import`/`remove` actions; its presence (subscribed at
//! window level for sidebar visibility) toggles the import button. Rows use
//! the VPN-specific row widget (connect/disconnect + delete); the daemon-side
//! subscription set is derived from this page's store registration.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::entity::network::{
    Vpn, VpnManager, VpnState, VPN_ENTITY_TYPE, VPN_MANAGER_ENTITY_TYPE,
};
use waft_protocol::Urn;

use crate::i18n::t;
use crate::search_index::SearchIndex;
use crate::subscription::subscribe_entities;
use crate::vpn::vpn_row::{VpnRow, VpnRowOutput, VpnRowProps};

pub struct VpnPage {
    pub root: gtk::Box,
}

struct VpnPageState {
    group: adw::PreferencesGroup,
    rows: HashMap<String, VpnRow>,
}

impl VpnPage {
    pub fn new(
        entity_store: &Rc<EntityStore>,
        action_callback: &EntityActionCallback,
        search_index: &Rc<RefCell<SearchIndex>>,
    ) -> Self {
        let root = crate::page_layout::page_root();

        let group = adw::PreferencesGroup::builder()
            .title(t("settings-vpn"))
            .build();

        let import_button =
            gtk::Button::builder().label(t("vpn-import")).css_classes(["flat"]).build();
        group.set_header_suffix(Some(&import_button));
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

        // Manager presence toggles the import button. The window subscribes
        // the same type for sidebar visibility; this registration only needs
        // to observe the entity when the page is open.
        {
            let store = entity_store.clone();
            let import_button = import_button.clone();
            entity_store.subscribe_type(VPN_MANAGER_ENTITY_TYPE, move || {
                let present = !store
                    .get_entities_typed::<VpnManager>(VPN_MANAGER_ENTITY_TYPE)
                    .is_empty();
                import_button.set_visible(present);
            });
        }

        // Import: file dialog for .ovpn (OpenVPN) and .conf (WireGuard).
        {
            let cb = action_callback.clone();
            import_button.connect_clicked(move |button| {
                let window = button
                    .root()
                    .and_then(|r| r.downcast::<gtk::Window>().ok());
                show_import_dialog(&window, &cb);
            });
        }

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
        ordered.sort_by(|(ua, a), (ub, b)| {
            (a.name.as_str(), ua.as_str()).cmp(&(b.name.as_str(), ub.as_str()))
        });

        // Remove rows for VPNs no longer present.
        let seen: std::collections::HashSet<String> = ordered
            .iter()
            .map(|(urn, _)| urn.as_str().to_string())
            .collect();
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
            let connected = vpn.state == VpnState::Connected;
            if let Some(row) = st.rows.get(&urn_str) {
                row.update(&VpnRowProps {
                    name: vpn.name.clone(),
                    connected,
                });
            } else {
                let row = VpnRow::build(&VpnRowProps {
                    name: vpn.name.clone(),
                    connected,
                });
                let row_urn = urn.clone();
                let vpn_name = vpn.name.clone();
                let cb = action_callback.clone();
                row.connect_output(move |output| match output {
                    VpnRowOutput::Activate => {
                        cb(row_urn.clone(), "connect".to_string(), serde_json::Value::Null);
                    }
                    VpnRowOutput::Deactivate => {
                        cb(
                            row_urn.clone(),
                            "disconnect".to_string(),
                            serde_json::Value::Null,
                        );
                    }
                    VpnRowOutput::Remove => {
                        cb(
                            manager_urn(),
                            "remove".to_string(),
                            serde_json::json!({ "name": vpn_name }),
                        );
                    }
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
            row.set_subtitle(&subtitle);
        }
    }
}

fn manager_urn() -> Urn {
    Urn::new("networkmanager", VPN_MANAGER_ENTITY_TYPE, "host")
}

/// Open a file dialog filtered to VPN configuration files and send the
/// `import` action with the picked path.
fn show_import_dialog(window: &Option<gtk::Window>, action_callback: &EntityActionCallback) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(&t("vpn-config-filter")));
    filter.add_pattern("*.ovpn");
    filter.add_pattern("*.conf");
    let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);

    let dialog = gtk::FileDialog::builder()
        .title(t("vpn-import"))
        .modal(true)
        .filters(&filters)
        .build();

    let cb = action_callback.clone();
    dialog.open(
        window.as_ref(),
        gtk::gio::Cancellable::NONE,
        move |result: Result<gtk::gio::File, gtk::glib::Error>| {
            let file = match result {
                Ok(f) => f,
                Err(e) => {
                    if !e.matches(gtk::gio::IOErrorEnum::Cancelled) {
                        log::warn!("[vpn] Import dialog failed: {e}");
                    }
                    return;
                }
            };
            let Some(path) = file.path() else {
                return;
            };
            cb(
                manager_urn(),
                "import".to_string(),
                serde_json::json!({ "path": path.to_string_lossy() }),
            );
        },
    );
}
