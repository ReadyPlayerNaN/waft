//! VPN page: lists VPN connections with connect/disconnect actions, profile
//! import, and a per-profile settings detail sub-page.
//!
//! Smart container over the `vpn` and `vpn-manager` entity types. The manager
//! singleton hosts the `import`/`remove` actions; its presence (subscribed at
//! window level for sidebar visibility) controls the Add menu. Rows push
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
use waft_protocol::Urn;
use waft_protocol::entity::network::{
    VPN_ENTITY_TYPE, VPN_MANAGER_ENTITY_TYPE, Vpn, VpnManager, VpnState, VpnType,
};

use crate::display::settings_sub_page::SettingsSubPage;
use crate::i18n::t;
use crate::search_index::SearchIndex;
use crate::subscription::subscribe_entities;
use crate::vpn::vpn_detail::{VpnDetailOutput, VpnDetailPage, VpnDetailProps};
use crate::vpn::vpn_row::{VpnEngine, VpnRow, VpnRowOutput, VpnRowProps};

fn vpn_presentation(urn: &Urn, vpn: &Vpn) -> (String, VpnEngine) {
    if vpn.netbird.is_some() {
        let name = if urn.as_str() == "networkmanager/vpn/netbird/vpn/default" {
            t("vpn-netbird-default")
        } else {
            vpn.name.clone()
        };
        (name, VpnEngine::NetBird)
    } else {
        let engine = match vpn.vpn_type {
            VpnType::Wireguard => VpnEngine::WireGuard,
            VpnType::Vpn => VpnEngine::Other,
        };
        (vpn.name.clone(), engine)
    }
}

pub(crate) fn is_netbird_action(urn: &Urn, action: &str) -> bool {
    urn.as_str().starts_with("networkmanager/vpn/netbird/vpn/")
        || (urn.entity_type() == VPN_MANAGER_ENTITY_TYPE && action == "add-netbird")
}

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

        let menu = gtk::gio::Menu::new();
        menu.append(Some(&t("vpn-import")), Some("vpn.import"));
        let add_button = gtk::MenuButton::builder()
            .label(t("vpn-add"))
            .menu_model(&menu)
            .visible(false)
            .build();
        group.set_header_suffix(Some(&add_button));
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

        let pending_netbird = Rc::new(RefCell::new(std::collections::HashSet::new()));
        let pending = pending_netbird.clone();
        entity_store.on_action_success(move |id, _| {
            pending.borrow_mut().remove(&id);
        });
        let pending = pending_netbird.clone();
        let anchor = navigation_view.downgrade();
        entity_store.on_action_error_details(move |id, error| {
            if pending.borrow_mut().remove(&id)
                && let Some(anchor) = anchor.upgrade().filter(|view| view.root().is_some())
            {
                let dialog = adw::AlertDialog::builder()
                    .heading(t("vpn-netbird-action-failed"))
                    .body(error.message.as_str())
                    .build();
                dialog.add_response("close", &t("vpn-netbird-close"));
                dialog.present(Some(&anchor));
            }
        });
        let pending = pending_netbird.clone();
        entity_store.on_disconnect(move || pending.borrow_mut().clear());
        let dispatch = action_callback.clone();
        let action_callback: EntityActionCallback = Rc::new(move |urn, action, params| {
            let netbird = is_netbird_action(&urn, &action);
            let id = dispatch(urn, action, params)?;
            if netbird {
                pending_netbird.borrow_mut().insert(id);
            }
            Some(id)
        });

        subscribe_entities::<Vpn, _>(entity_store, VPN_ENTITY_TYPE, {
            let state = state.clone();
            let cb = action_callback.clone();
            move |vpns| {
                Self::reconcile(&state, &vpns, &cb);
            }
        });

        let actions = gtk::gio::SimpleActionGroup::new();
        let import = gtk::gio::SimpleAction::new("import", None);
        let parent = add_button.downgrade();
        let cb = action_callback.clone();
        import.connect_activate(move |_, _| {
            if let Some(button) = parent.upgrade() {
                let window = button.root().and_then(|r| r.downcast::<gtk::Window>().ok());
                show_import_dialog(&window, &cb);
            }
        });
        actions.add_action(&import);

        let add_netbird = gtk::gio::SimpleAction::new("add-netbird", None);
        add_netbird.set_enabled(false);
        let parent = add_button.downgrade();
        add_netbird.connect_activate(move |_, _| {
            if let Some(button) = parent.upgrade() {
                show_add_netbird(&button, &action_callback);
            }
        });
        actions.add_action(&add_netbird);
        add_button.insert_action_group("vpn", Some(&actions));

        subscribe_entities::<VpnManager, _>(
            entity_store,
            VPN_MANAGER_ENTITY_TYPE,
            move |managers| {
                add_button.set_visible(!managers.is_empty());
                let available = managers.iter().any(|(_, manager)| manager.netbird_add);
                if available != add_netbird.is_enabled() {
                    add_netbird.set_enabled(available);
                    if available {
                        menu.append(Some(&t("vpn-netbird-add")), Some("vpn.add-netbird"));
                    } else {
                        menu.remove(1);
                    }
                }
            },
        );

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
            let sign_in_pending = vpn
                .netbird
                .as_ref()
                .is_some_and(|profile| profile.sign_in_pending);
            let detail_props = VpnDetailProps::from(vpn);
            let (display_name, engine) = vpn_presentation(urn, vpn);

            // Adopt an orphaned detail page when its rename target arrives.
            let orphan_key: Option<String> = st
                .orphaned
                .keys()
                .filter(|_| vpn.netbird.is_none())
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
                    vpn.netbird.is_some(),
                    &navigation_view,
                    action_callback,
                    &pending_renames,
                );
                orphan.detail_page.update(&detail_props);

                // Rebuild the list row under the new name; detail page,
                // sub-page and nav callback stay alive so the open page
                // does not close.
                let row = VpnRow::build(&VpnRowProps {
                    name: display_name.clone(),
                    engine,
                    state: vpn.state,
                    sign_in_pending,
                    on_navigate: Some(orphan.nav_fn.clone()),
                });
                wire_row_output(&row, urn, action_callback);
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
                    name: display_name.clone(),
                    engine,
                    state: vpn.state,
                    sign_in_pending,
                    on_navigate: Some(entry.nav_fn.clone()),
                });
                entry.detail_page.update(&detail_props);
                entry.sub_page.root.set_title(&display_name);
            } else {
                // Detail sub-page: pushed when the row is activated.
                let detail_page = VpnDetailPage::new(&detail_props);
                wire_detail_output(
                    &detail_page,
                    urn.clone(),
                    vpn.name.clone(),
                    vpn.netbird.is_some(),
                    &navigation_view,
                    action_callback,
                    &pending_renames,
                );
                let sub_page = Rc::new(SettingsSubPage::new(&display_name, &detail_page.root));
                let sub_page_for_nav = sub_page.clone();
                let navigation_view_for_nav = navigation_view.clone();
                let nav_fn: Rc<dyn Fn()> = Rc::new(move || {
                    navigation_view_for_nav.push(&sub_page_for_nav.root);
                });

                let row = VpnRow::build(&VpnRowProps {
                    name: display_name,
                    engine,
                    state: vpn.state,
                    sign_in_pending,
                    on_navigate: Some(nav_fn.clone()),
                });
                wire_row_output(&row, urn, action_callback);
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
            let reason = vpn
                .netbird
                .as_ref()
                .and_then(|profile| profile.unavailable_reason.as_deref());
            entry.row.set_subtitle(reason.unwrap_or(&subtitle));
        }
    }
}

fn vpn_action(output: VpnRowOutput) -> &'static str {
    match output {
        VpnRowOutput::Activate => "connect",
        VpnRowOutput::Deactivate => "disconnect",
        VpnRowOutput::CancelSignIn => "cancel-sign-in",
    }
}

fn wire_row_output(row: &VpnRow, urn: &Urn, action_callback: &EntityActionCallback) {
    let urn = urn.clone();
    let cb = action_callback.clone();
    row.connect_output(move |output| {
        cb(
            urn.clone(),
            vpn_action(output).into(),
            serde_json::Value::Null,
        );
    });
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
    netbird: bool,
    navigation_view: &adw::NavigationView,
    action_callback: &EntityActionCallback,
    pending_renames: &Rc<RefCell<HashMap<String, String>>>,
) {
    let cb = action_callback.clone();
    let nav_view = navigation_view.clone();
    let pending = pending_renames.clone();
    detail_page.connect_output(move |output| match output {
        VpnDetailOutput::UpdateSettings { settings } => {
            if !netbird && let Some(new_name) = settings.get("name").and_then(|v| v.as_str()) {
                pending
                    .borrow_mut()
                    .insert(row_urn.as_str().to_string(), new_name.to_string());
            }
            cb(row_urn.clone(), "update-settings".to_string(), settings);
        }
        VpnDetailOutput::Switch => {
            cb(row_urn.clone(), "switch".into(), serde_json::Value::Null);
        }
        VpnDetailOutput::CancelSignIn => {
            cb(
                row_urn.clone(),
                "cancel-sign-in".into(),
                serde_json::Value::Null,
            );
        }
        VpnDetailOutput::Remove { current_name } => {
            let remove_urn = row_urn.clone();
            let cb_inner = cb.clone();
            let nav_inner = nav_view.clone();
            let vpn_name_confirm = vpn_name.clone();
            let confirm = adw::AlertDialog::builder()
                .heading(t("vpn-detail-remove-confirm-title"))
                .body(if netbird {
                    format!("{current_name}\n\n{}", t("vpn-netbird-remove-confirm"))
                } else {
                    t("vpn-detail-remove-confirm-body")
                })
                .close_response("cancel")
                .default_response("cancel")
                .build();
            confirm.add_response("cancel", &t("notif-cancel"));
            confirm.add_response("remove", &t("vpn-detail-remove"));
            confirm.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
            confirm.connect_response(None, move |_, response| {
                if response == "remove" {
                    if netbird {
                        cb_inner(remove_urn.clone(), "remove".into(), serde_json::Value::Null);
                    } else {
                        cb_inner(
                            manager_urn(),
                            "remove".into(),
                            serde_json::json!({ "name": vpn_name_confirm }),
                        );
                        nav_inner.pop();
                    }
                }
            });
            confirm.present(Some(&nav_view));
        }
    });
}

fn show_add_netbird(parent: &impl IsA<gtk::Widget>, action_callback: &EntityActionCallback) {
    let fields = adw::PreferencesGroup::new();
    let name = adw::EntryRow::builder()
        .title(t("vpn-netbird-name"))
        .build();
    let url = adw::EntryRow::builder().title(t("vpn-netbird-url")).build();
    fields.add(&name);
    fields.add(&url);
    let dialog = adw::AlertDialog::builder()
        .heading(t("vpn-netbird-add"))
        .extra_child(&fields)
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", &t("notif-cancel"));
    dialog.add_response("add", &t("vpn-netbird-create"));
    dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("add", false);
    name.connect_changed({
        let dialog = dialog.downgrade();
        move |name| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.set_response_enabled("add", !name.text().trim().is_empty());
            }
        }
    });
    let cb = action_callback.clone();
    dialog.connect_response(Some("add"), move |_, _| {
        let mut params = serde_json::json!({ "name": name.text().as_str() });
        if !url.text().trim().is_empty() {
            params["management_url"] = serde_json::json!(url.text().as_str());
        }
        cb(manager_urn(), "add-netbird".into(), params);
    });
    dialog.present(Some(parent));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GTK display; run this test alone"]
    fn gtk_vpn_add_menu_tracks_netbird_availability() {
        use waft_protocol::message::AppNotification;

        gtk::init().expect("GTK display");
        adw::init().expect("Adwaita");
        crate::resources::register();
        let store = Rc::new(EntityStore::new());
        let callback: EntityActionCallback = Rc::new(|_, _, _| None);
        let nav = adw::NavigationView::new();
        let page = VpnPage::new(
            &store,
            &callback,
            &Rc::new(RefCell::new(SearchIndex::new())),
            &nav,
        );
        let group = page
            .root
            .first_child()
            .expect("gtk vpn add menu tracks netbird availability")
            .downcast::<adw::PreferencesGroup>()
            .expect("gtk vpn add menu tracks netbird availability");
        let add = group
            .header_suffix()
            .expect("gtk vpn add menu tracks netbird availability")
            .downcast::<gtk::MenuButton>()
            .expect("gtk vpn add menu tracks netbird availability");
        let menu = add.menu_model().expect("gtk vpn add menu tracks netbird availability");
        assert!(!add.is_visible());

        let window = adw::Window::new();
        window.set_content(Some(&page.root));
        window.present();
        for (available, count) in [(false, 1), (true, 2), (false, 1)] {
            store.handle_notification(AppNotification::EntityUpdated {
                urn: manager_urn(),
                entity_type: None,
                data: serde_json::json!({"profile_count": 0, "netbird_add": available}),
            });
            assert!(add.is_visible());
            assert_eq!(menu.n_items(), count);
            if available {
                add.activate_action("vpn.add-netbird", None).expect("gtk vpn add menu tracks netbird availability");
                let dialog = window
                    .visible_dialog()
                    .expect("gtk vpn add menu tracks netbird availability")
                    .downcast::<adw::AlertDialog>()
                    .expect("gtk vpn add menu tracks netbird availability");
                assert_eq!(
                    dialog.heading().as_deref(),
                    Some(t("vpn-netbird-add").as_str())
                );
                dialog.force_close();
            }
        }
        window.close();
    }

    #[test]
    fn vpn_row_dispatches_backend_independent_actions() {
        assert_eq!(vpn_action(VpnRowOutput::Activate), "connect");
        assert_eq!(vpn_action(VpnRowOutput::Deactivate), "disconnect");
        assert_eq!(vpn_action(VpnRowOutput::CancelSignIn), "cancel-sign-in");
    }

    fn find_button(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(button) = widget.downcast_ref::<gtk::Button>()
            && button.label().as_deref() == Some(label)
        {
            return Some(button.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(button) = find_button(&widget, label) {
                return Some(button);
            }
            child = widget.next_sibling();
        }
        None
    }

    #[test]
    #[ignore = "requires a GTK display; run this test alone"]
    fn gtk_renamed_netbird_removal_confirms_current_name_and_dispatches_stable_urn() {
        gtk::init().expect("GTK display");
        adw::init().expect("Adwaita");
        crate::resources::register();
        let nav = adw::NavigationView::new();
        let window = adw::Window::new();
        window.set_content(Some(&nav));
        let mut props = VpnDetailProps::from(
            &serde_json::from_value::<Vpn>(serde_json::json!({
                "name": "Old NetBird name",
                "state": "Disconnected",
                "vpn_type": "vpn",
                "netbird": {"profile_mutable": true, "settings_editable": true}
            }))
            .expect("gtk renamed netbird removal confirms current name and dispatches stable urn"),
        );
        let page = VpnDetailPage::new(&props);
        let sub_page = SettingsSubPage::new(&props.name, &page.root);
        nav.push(&sub_page.root);
        window.present();
        let urn = Urn::new("networkmanager", VPN_ENTITY_TYPE, "netbird")
            .child(VPN_ENTITY_TYPE, "stable-id");
        let requests = Rc::new(RefCell::new(Vec::new()));
        let callback: EntityActionCallback = {
            let requests = requests.clone();
            Rc::new(move |urn, action, params| {
                requests.borrow_mut().push((urn, action, params));
                Some(uuid::Uuid::new_v4())
            })
        };
        wire_detail_output(
            &page,
            urn.clone(),
            props.name.clone(),
            true,
            &nav,
            &callback,
            &Rc::default(),
        );
        props.name = "New NetBird name".into();
        page.update(&props);
        find_button(page.root.upcast_ref(), &t("vpn-detail-remove"))
            .expect("gtk renamed netbird removal confirms current name and dispatches stable urn")
            .emit_clicked();
        let dialog = window
            .visible_dialog()
            .expect("gtk renamed netbird removal confirms current name and dispatches stable urn")
            .downcast::<adw::AlertDialog>()
            .expect("gtk renamed netbird removal confirms current name and dispatches stable urn");
        assert!(dialog.body().starts_with("New NetBird name\n"));
        assert!(
            requests.borrow().is_empty(),
            "removal must be confirmed first"
        );
        dialog.emit_by_name::<()>("response", &[&"remove"]);
        assert_eq!(
            *requests.borrow(),
            [(urn, "remove".into(), serde_json::Value::Null)]
        );
        window.close();
    }
}
