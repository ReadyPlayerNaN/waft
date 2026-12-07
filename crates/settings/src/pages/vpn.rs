//! VPN page: lists VPN connections with connect/disconnect actions, profile
//! import, and a per-profile settings detail sub-page.
//!
//! Smart container over the `vpn` and `vpn-manager` entity types. The manager
//! singleton hosts the `import`/`remove` actions; its presence (subscribed at
//! window level for sidebar visibility) toggles the import button. Rows push
//! a detail sub-page onto the NavigationView on activation; the detail page
//! hosts rename, autoconnect, WireGuard settings and the destructive delete.
//! The daemon-side subscription set is derived from this page's store
//! registration.
//!
//! Rename keeps the detail page open: the entity URN is the profile name, so
//! a rename removes the old entity and adds a new one. The page records the
//! pending rename, parks the detail sub-page as an orphan when the old URN
//! disappears, and adopts it when the renamed entity arrives.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::entity::network::{
    Vpn, VpnManager, VpnState, VPN_ENTITY_TYPE, VPN_MANAGER_ENTITY_TYPE,
};
use waft_protocol::Urn;

use crate::display::settings_sub_page::SettingsSubPage;
use crate::i18n::t;
use crate::search_index::SearchIndex;
use crate::subscription::subscribe_entities;
use crate::vpn::vpn_detail::{VpnDetailOutput, VpnDetailPage, VpnDetailProps};
use crate::vpn::vpn_row::{VpnRow, VpnRowOutput, VpnRowProps};

pub struct VpnPage {
    pub root: gtk::Box,
}

/// One VPN profile: list row plus its detail sub-page.
struct VpnEntry {
    row: VpnRow,
    detail_page: VpnDetailPage,
    sub_page: Rc<SettingsSubPage>,
    nav_fn: Rc<dyn Fn()>,
}

struct VpnPageState {
    group: adw::PreferencesGroup,
    navigation_view: adw::NavigationView,
    entries: HashMap<String, VpnEntry>,
    /// Detail pages of renamed profiles: old URN -> entry. The list row is
    /// gone but the open detail sub-page stays in the NavigationView until
    /// the renamed entity arrives and adopts it.
    orphaned: HashMap<String, VpnEntry>,
    /// In-flight renames: old URN -> new profile name.
    pending_renames: Rc<RefCell<HashMap<String, String>>>,
}

impl VpnPage {
    pub fn new(
        entity_store: &Rc<EntityStore>,
        action_callback: &EntityActionCallback,
        search_index: &Rc<RefCell<SearchIndex>>,
        navigation_view: &adw::NavigationView,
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
            navigation_view: navigation_view.clone(),
            entries: HashMap::new(),
            orphaned: HashMap::new(),
            pending_renames: Rc::new(RefCell::new(HashMap::new())),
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
        let navigation_view = st.navigation_view.clone();
        let pending_renames = st.pending_renames.clone();

        // Stable ordering: sort by name, then URN as tie-breaker.
        let mut ordered: Vec<&(Urn, Vpn)> = vpns.iter().collect();
        ordered.sort_by(|(ua, a), (ub, b)| {
            (a.name.as_str(), ua.as_str()).cmp(&(b.name.as_str(), ub.as_str()))
        });

        // Remove rows for VPNs no longer present. Renamed profiles park their
        // detail sub-page in `orphaned` so an open detail page survives.
        let seen: std::collections::HashSet<String> = ordered
            .iter()
            .map(|(urn, _)| urn.as_str().to_string())
            .collect();
        let to_remove: Vec<String> = st
            .entries
            .keys()
            .filter(|k| !seen.contains(*k))
            .cloned()
            .collect();
        for key in to_remove {
            let entry = st
                .entries
                .remove(&key)
                .expect("entry exists in removal pass");
            st.group.remove(&entry.row.widget());
            if st.pending_renames.borrow().contains_key(&key) {
                st.orphaned.insert(key, entry);
            } else {
                st.navigation_view.remove(&entry.sub_page.root);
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
            let detail_props = VpnDetailProps::from(vpn);

            // Adopt an orphaned detail page when its rename target arrives.
            let orphan_key: Option<String> = st
                .orphaned
                .keys()
                .find(|old_key| {
                    st.pending_renames
                        .borrow()
                        .get(*old_key)
                        .is_some_and(|target| target == &vpn.name)
                })
                .cloned();
            if let Some(old_key) = orphan_key {
                let orphan = st.orphaned.remove(&old_key).expect("orphan exists");
                st.pending_renames.borrow_mut().remove(&old_key);
                wire_detail_output(
                    &orphan.detail_page,
                    urn.clone(),
                    vpn.name.clone(),
                    &navigation_view,
                    action_callback,
                    &pending_renames,
                );
                orphan.detail_page.update(&detail_props);

                // Rebuild the list row under the new name; detail page,
                // sub-page and nav callback stay alive so the open page
                // does not close.
                let row = VpnRow::build(&VpnRowProps {
                    name: vpn.name.clone(),
                    connected,
                    on_navigate: Some(orphan.nav_fn.clone()),
                });
                let row_urn = urn.clone();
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
                });
                st.group.add(&row.widget());
                st.entries.insert(
                    urn_str.clone(),
                    VpnEntry {
                        row,
                        detail_page: orphan.detail_page,
                        sub_page: orphan.sub_page,
                        nav_fn: orphan.nav_fn,
                    },
                );
            }

            if let Some(entry) = st.entries.get(&urn_str) {
                entry.row.update(&VpnRowProps {
                    name: vpn.name.clone(),
                    connected,
                    on_navigate: Some(entry.nav_fn.clone()),
                });
                entry.detail_page.update(&detail_props);
            } else {
                // Detail sub-page: pushed when the row is activated.
                let detail_page = VpnDetailPage::new(&detail_props);
                wire_detail_output(
                    &detail_page,
                    urn.clone(),
                    vpn.name.clone(),
                    &navigation_view,
                    action_callback,
                    &pending_renames,
                );
                let sub_page = Rc::new(SettingsSubPage::new(&vpn.name, &detail_page.root));
                let sub_page_for_nav = sub_page.clone();
                let navigation_view_for_nav = navigation_view.clone();
                let nav_fn: Rc<dyn Fn()> = Rc::new(move || {
                    navigation_view_for_nav.push(&sub_page_for_nav.root);
                });

                let row = VpnRow::build(&VpnRowProps {
                    name: vpn.name.clone(),
                    connected,
                    on_navigate: Some(nav_fn.clone()),
                });
                let row_urn = urn.clone();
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
                });
                st.group.add(&row.widget());
                st.entries.insert(
                    urn_str.clone(),
                    VpnEntry {
                        row,
                        detail_page,
                        sub_page,
                        nav_fn,
                    },
                );
            }

            let entry = st
                .entries
                .get(&urn_str)
                .expect("vpn entry exists after insert/update");
            let subtitle = match vpn.state {
                VpnState::Connected => t("wired-connected"),
                VpnState::Connecting => t("vpn-connecting"),
                VpnState::Disconnecting => t("vpn-disconnecting"),
                VpnState::Disconnected => String::new(),
            };
            entry.row.set_subtitle(&subtitle);
        }
    }
}

fn manager_urn() -> Urn {
    Urn::new("networkmanager", VPN_MANAGER_ENTITY_TYPE, "host")
}

/// Wire the detail page outputs: settings updates (recording pending renames
/// so the open page survives the URN change), and delete with a confirmation
/// dialog.
fn wire_detail_output(
    detail_page: &VpnDetailPage,
    row_urn: Urn,
    vpn_name: String,
    navigation_view: &adw::NavigationView,
    action_callback: &EntityActionCallback,
    pending_renames: &Rc<RefCell<HashMap<String, String>>>,
) {
    let cb = action_callback.clone();
    let nav_view = navigation_view.clone();
    let pending = pending_renames.clone();
    detail_page.connect_output(move |output| match output {
        VpnDetailOutput::UpdateSettings { settings } => {
            if let Some(new_name) = settings.get("name").and_then(|v| v.as_str()) {
                pending
                    .borrow_mut()
                    .insert(row_urn.as_str().to_string(), new_name.to_string());
            }
            cb(row_urn.clone(), "update-settings".to_string(), settings);
        }
        VpnDetailOutput::Remove => {
            let cb_inner = cb.clone();
            let nav_inner = nav_view.clone();
            let vpn_name_confirm = vpn_name.clone();
            let confirm = adw::AlertDialog::builder()
                .heading(t("vpn-detail-remove-confirm-title"))
                .body(t("vpn-detail-remove-confirm-body"))
                .close_response("cancel")
                .default_response("cancel")
                .build();
            confirm.add_response("cancel", &t("notif-cancel"));
            confirm.add_response("remove", &t("vpn-detail-remove"));
            confirm.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
            confirm.connect_response(None, move |_, response| {
                if response == "remove" {
                    cb_inner(
                        manager_urn(),
                        "remove".to_string(),
                        serde_json::json!({ "name": vpn_name_confirm }),
                    );
                    nav_inner.pop();
                }
            });
            confirm.present(Some(&nav_view));
        }
    });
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
