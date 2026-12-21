//! Settings category sidebar.
//!
//! Dumb widget displaying settings items grouped by category. Emits
//! `SidebarOutput::Selected` when the user picks a page.
//! Supports dynamic visibility of rows (e.g. WiFi hidden when no adapter).
//! Includes a search bar that filters settings and shows results inline.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use waft_ui_gtk::icons::IconWidget;

use crate::i18n::t;
use crate::search_index::SearchIndex;
use crate::search_results::{SearchResultRef, SearchResults, SearchResultsOutput};

/// Output events from the sidebar.
pub enum SidebarOutput {
    /// A page was selected by the user (from category list or search).
    Selected {
        /// Stable identifier for stack page routing.
        page_id: String,
        /// Human-readable title for the content header.
        title: String,
    },
    /// A search result was selected with section/input info for post-construction lookup.
    SearchSelected {
        /// Stable identifier for stack page routing.
        page_id: String,
        /// Human-readable title for the content header.
        page_title: String,
        /// Section title for widget lookup after page construction.
        section_title: Option<String>,
        /// Input title for widget lookup after page construction.
        input_title: Option<String>,
    },
}

/// Callback type for sidebar output events.
type OutputCallback = Rc<RefCell<Option<Box<dyn Fn(SidebarOutput)>>>>;

/// An item in the sidebar.
struct SidebarItem {
    /// Stable identifier used for stack page routing.
    page_id: &'static str,
    /// Display title shown to the user.
    title: String,
    /// Icon name.
    icon: &'static str,
    /// Initial visibility.
    visible: bool,
}

/// A group of sidebar items under a category header.
pub(crate) struct SidebarCategory {
    pub id: &'static str,
    pub label: String,
    items: Vec<SidebarItem>,
}

/// Returns the category layout for the sidebar.
pub(crate) fn categories() -> Vec<SidebarCategory> {
    vec![
        SidebarCategory {
            id: "connectivity",
            label: t("sidebar-connectivity"),
            items: vec![
                SidebarItem {
                    page_id: "bluetooth",
                    title: t("settings-bluetooth"),
                    icon: "bluetooth-active-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "wifi",
                    title: t("settings-wifi"),
                    icon: "network-wireless-symbolic",
                    visible: false,
                },
                SidebarItem {
                    page_id: "wired",
                    title: t("settings-wired"),
                    icon: "network-wired-symbolic",
                    visible: false,
                },
                SidebarItem {
                    page_id: "vpn",
                    title: t("settings-vpn"),
                    icon: "network-vpn-symbolic",
                    visible: false,
                },
                SidebarItem {
                    page_id: "online-accounts",
                    title: t("settings-online-accounts"),
                    icon: "contacts-symbolic",
                    visible: true,
                },
            ],
        },
        SidebarCategory {
            id: "visual",
            label: t("sidebar-visual"),
            items: vec![
                SidebarItem {
                    page_id: "appearance",
                    title: t("settings-appearance"),
                    icon: "preferences-desktop-appearance-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "display",
                    title: t("settings-display"),
                    icon: "preferences-desktop-display-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "windows",
                    title: t("settings-windows"),
                    icon: "preferences-desktop-default-applications-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "wallpaper",
                    title: t("settings-wallpaper"),
                    icon: "preferences-desktop-wallpaper-symbolic",
                    visible: true,
                },
            ],
        },
        SidebarCategory {
            id: "audio",
            label: t("settings-audio"),
            items: vec![
                SidebarItem {
                    page_id: "audio-output",
                    title: t("audio-output-devices"),
                    icon: "audio-speakers-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "audio-input",
                    title: t("audio-input-devices"),
                    icon: "audio-input-microphone-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "audio-streams",
                    title: t("audio-streams"),
                    icon: "multimedia-volume-control-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "audio-patchbay",
                    title: t("patchbay-title"),
                    icon: "preferences-system-symbolic",
                    visible: true,
                },
            ],
        },
        SidebarCategory {
            id: "feedback",
            label: t("sidebar-feedback"),
            items: vec![
                SidebarItem {
                    page_id: "notifications",
                    title: t("settings-notifications"),
                    icon: "preferences-system-notifications-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "sounds",
                    title: t("settings-sounds"),
                    icon: "audio-speakers-symbolic",
                    visible: true,
                },
            ],
        },
        SidebarCategory {
            id: "inputs",
            label: t("sidebar-inputs"),
            items: vec![
                SidebarItem {
                    page_id: "keyboard",
                    title: t("settings-keyboard"),
                    icon: "input-keyboard-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "keyboard-shortcuts",
                    title: t("settings-keyboard-shortcuts"),
                    icon: "preferences-desktop-keyboard-shortcuts-symbolic",
                    visible: true,
                },
            ],
        },
        SidebarCategory {
            id: "info",
            label: t("sidebar-info"),
            items: vec![SidebarItem {
                page_id: "weather",
                title: t("settings-weather"),
                icon: "weather-clear-symbolic",
                visible: true,
            }],
        },
        SidebarCategory {
            id: "system",
            label: t("sidebar-system"),
            items: vec![
                SidebarItem {
                    page_id: "power",
                    title: t("settings-power"),
                    icon: "power-profile-balanced-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "plugins",
                    title: t("settings-plugins"),
                    icon: "application-x-addon-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "providers",
                    title: t("settings-providers"),
                    icon: "applications-science-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "activity",
                    title: t("settings-activity"),
                    icon: "media-record-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "services",
                    title: t("settings-services"),
                    icon: "system-run-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "startup",
                    title: t("settings-startup"),
                    icon: "system-run-symbolic",
                    visible: true,
                },
                SidebarItem {
                    page_id: "projects",
                    title: t("settings-projects"),
                    icon: "folder-open-symbolic",
                    visible: true,
                },
            ],
        },
        SidebarCategory {
            id: "automation",
            label: t("sidebar-automation"),
            items: vec![SidebarItem {
                page_id: "scheduled-tasks",
                title: t("settings-scheduled-tasks"),
                icon: "preferences-system-time-symbolic",
                visible: true,
            }],
        },
    ]
}

pub(crate) fn navigation_row(id: &str, title: &str, icon: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .activatable(true)
        .action_name("app.navigate-to")
        .action_target(&id.to_variant())
        .build();
    row.add_prefix(IconWidget::from_name(icon, 18).widget());
    row.add_suffix(IconWidget::from_name("go-next-symbolic", 16).widget());
    row
}

/// Current state, reconciled in place when a provider changes or disappears.
pub(crate) fn category_overview(
    id: &str,
    store: &Rc<waft_client::EntityStore>,
    cb: &waft_client::EntityActionCallback,
) -> gtk::Box {
    // Detail pages own search targets; overview instances must not replace them.
    let index = Rc::new(RefCell::new(SearchIndex::new()));
    use waft_protocol::entity::{
        bluetooth, display, keyboard, notification, power, session, weather,
    };
    let root = crate::page_layout::page_root();
    let group = adw::PreferencesGroup::new();
    root.append(&group);
    macro_rules! summary {
        ($label:expr, $entity:ty, $kind:expr, $format:expr) => {{
            let row = adw::ActionRow::builder()
                .title(t($label))
                .subtitle(t("providers-unavailable"))
                .use_markup(false)
                .build();
            group.add(&row);
            crate::subscription::subscribe_entities::<$entity, _>(store, $kind, move |entities| {
                let mut values: Vec<String> =
                    entities.into_iter().map(|(_, v)| v).map($format).collect();
                values.sort();
                values.dedup();
                row.set_subtitle(&if values.is_empty() {
                    t("providers-unavailable")
                } else {
                    values.join(" · ")
                });
            });
        }};
    }
    let state = |on| {
        t(if on {
            "windows-enabled"
        } else {
            "wifi-ip-disabled"
        })
    };
    match id {
        "connectivity" => {
            use waft_protocol::entity::network;
            summary!(
                "sidebar-connectivity",
                network::NetworkAdapter,
                network::ADAPTER_ENTITY_TYPE,
                |v| format!(
                    "{} — {}",
                    v.name,
                    t(if v.connected {
                        "bt-connected"
                    } else {
                        "bt-disconnected"
                    })
                )
            );
        }
        "visual" => {
            summary!(
                "settings-display",
                display::DisplayOutput,
                display::DISPLAY_OUTPUT_ENTITY_TYPE,
                move |v| format!("{} — {}", v.name, state(v.enabled))
            );
        }
        "feedback" => summary!(
            "notif-dnd",
            notification::Dnd,
            notification::DND_ENTITY_TYPE,
            move |v| state(v.active)
        ),
        "inputs" => {}
        "info" => summary!(
            "settings-weather",
            weather::Weather,
            weather::ENTITY_TYPE,
            |v| format!("{:.1} °C", v.temperature)
        ),
        "system" => {
            summary!(
                "power-battery-section",
                power::Battery,
                power::ENTITY_TYPE,
                |v| format!("{:.0} %", v.percentage)
            );
            summary!(
                "settings-power",
                power::PowerProfile,
                power::POWER_PROFILE_ENTITY_TYPE,
                |v| v.active_profile
            );
        }
        "automation" => summary!(
            "settings-scheduled-tasks",
            session::UserTimer,
            session::USER_TIMER_ENTITY_TYPE,
            move |v| format!("{} — {}", v.name, state(v.active))
        ),
        _ => unreachable!("unknown settings category"),
    }
    match id {
        "feedback" => {
            root.remove(&group);
            root.append(
                &crate::notifications::dnd_section::DndSection::new(store, cb, &index).root,
            );
            root.append(
                &crate::notifications::active_profile_section::ActiveProfileSection::new(
                    store, cb, &index,
                )
                .root,
            );
            root.append(
                &crate::sounds::defaults_section::DefaultsSection::new(store, cb, &index).root,
            );
        }
        "visual" => root.append(
            &crate::display::dark_mode_section::DarkModeSection::new(store, cb, &index, None).root,
        ),
        "system" => {
            root.remove(&group);
            root.append(&crate::pages::power::PowerPage::new(store, cb, &index).root);
        }
        "info" => {
            root.remove(&group);
            root.append(&crate::pages::weather::WeatherPage::new(store, cb, &index).root);
        }
        "automation" => {
            root.remove(&group);
            root.append(&crate::pages::scheduler::SchedulerPage::new(store, cb, &index).root);
        }
        "inputs" | "connectivity" => {
            let keyboard = id == "inputs";
            let actions = adw::PreferencesGroup::builder()
                .title(t("category-quick-settings"))
                .build();
            root.append(&actions);
            let tracked = Rc::new(RefCell::new(std::collections::HashMap::new()));
            let cb = cb.clone();
            let refresh = move |targets: Vec<(waft_protocol::Urn, String, bool)>| {
                let mut rows = tracked.borrow_mut();
                rows.retain(|urn, row| {
                    if targets.iter().any(|(u, _, _)| u == urn) {
                        true
                    } else {
                        actions.remove(row);
                        false
                    }
                });
                for (urn, label, enabled) in targets {
                    let row = rows.entry(urn.clone()).or_insert_with(|| {
                        let row = adw::ActionRow::builder()
                            .use_markup(false)
                            .activatable(true)
                            .build();
                        let button = gtk::Button::builder()
                            .label(t(if keyboard {
                                "category-next-layout"
                            } else {
                                "category-toggle-power"
                            }))
                            .valign(gtk::Align::Center)
                            .build();
                        row.add_suffix(&button);
                        row.set_activatable_widget(Some(&button));
                        let cb = cb.clone();
                        button.connect_clicked(move |_| {
                            cb(
                                urn.clone(),
                                if keyboard { "cycle" } else { "toggle-power" }.into(),
                                serde_json::Value::Null,
                            );
                        });
                        actions.add(&row);
                        row
                    });
                    row.set_title(&t(if keyboard {
                        "kb-active-layout"
                    } else {
                        "settings-bluetooth"
                    }));
                    row.set_subtitle(&label);
                    row.set_sensitive(enabled);
                }
                actions.set_visible(!rows.is_empty());
            };
            refresh(vec![]);
            if keyboard {
                crate::subscription::subscribe_entities::<keyboard::KeyboardLayout, _>(
                    store,
                    keyboard::ENTITY_TYPE,
                    move |v| {
                        refresh(
                            v.into_iter()
                                .map(|(u, l)| (u, l.current, l.available.len() > 1))
                                .collect(),
                        );
                    },
                );
            } else {
                crate::subscription::subscribe_entities::<bluetooth::BluetoothAdapter, _>(
                    store,
                    bluetooth::BluetoothAdapter::ENTITY_TYPE,
                    move |v| {
                        refresh(
                            v.into_iter()
                                .map(|(u, a)| {
                                    (u, format!("{} · {}", a.name, state(a.powered)), true)
                                })
                                .collect(),
                        );
                    },
                );
            }
        }
        _ => {}
    }
    root
}

/// Category sidebar widget with integrated search.
pub struct Sidebar {
    pub root: gtk::Box,
    pub search_bar: gtk::SearchBar,
    output_cb: OutputCallback,
    wifi_row: adw::ActionRow,
    wired_row: adw::ActionRow,
    vpn_row: adw::ActionRow,
    headers: Vec<adw::ActionRow>,
    list_boxes: Vec<gtk::ListBox>,
    search_index: Rc<RefCell<SearchIndex>>,
}

impl Sidebar {
    pub fn new(search_index: Rc<RefCell<SearchIndex>>) -> Self {
        let builder = gtk::Builder::from_resource("/com/waft/settings/sidebar.ui");
        let container: gtk::Box = builder
            .object("root")
            .expect("sidebar.ui must contain root");
        let search_bar: gtk::SearchBar = builder
            .object("search_bar")
            .expect("sidebar.ui must contain search_bar");
        let search_entry: gtk::SearchEntry = builder
            .object("search_entry")
            .expect("sidebar.ui must contain search_entry");
        let categories_box: gtk::Box = builder
            .object("categories_box")
            .expect("sidebar.ui must contain categories_box");
        let search_results_slot: gtk::Box = builder
            .object("search_results_slot")
            .expect("sidebar.ui must contain search_results_slot");
        let output_cb: OutputCallback = Rc::new(RefCell::new(None));
        let selecting = Rc::new(Cell::new(false));

        search_entry.set_placeholder_text(Some(&t("search-placeholder")));
        search_bar.connect_entry(&search_entry);

        // -- Search results (shown when searching) --
        let search_results = SearchResults::new();
        search_results.root.set_visible(false);
        search_results_slot.append(&search_results.root);

        let mut list_boxes: Vec<gtk::ListBox> = Vec::new();
        let mut wifi_row_slot: Option<adw::ActionRow> = None;
        let mut wired_row_slot: Option<adw::ActionRow> = None;
        let mut vpn_row_slot: Option<adw::ActionRow> = None;

        let mut headers = Vec::new();
        let sections = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();
        categories_box.append(&sections);
        for category in categories() {
            let header = adw::ActionRow::builder()
                .activatable(true)
                .title(&category.label)
                .action_name("app.navigate-to")
                .action_target(&category.id.to_variant())
                .build();
            header.add_prefix(IconWidget::from_name(category.items[0].icon, 18).widget());
            header.set_widget_name(category.id);
            sections.append(&header);

            // ListBox for this category's items
            let list_box = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::Single)
                .css_classes(["navigation-sidebar"])
                .build();

            for item in &category.items {
                let icon = IconWidget::from_name(item.icon, 16);
                let row = adw::ActionRow::builder()
                    .title(&item.title)
                    .activatable(true)
                    .visible(item.visible)
                    .build();
                row.add_prefix(icon.widget());

                // Store page_id on the row as widget name for retrieval in selection handler
                row.set_widget_name(item.page_id);

                if item.page_id == "wifi" {
                    wifi_row_slot = Some(row.clone());
                }
                if item.page_id == "wired" {
                    wired_row_slot = Some(row.clone());
                }
                if item.page_id == "vpn" {
                    vpn_row_slot = Some(row.clone());
                }

                list_box.append(&row);
            }

            let nested = gtk::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .visible(false)
                .child(&list_box)
                .build();
            let chevron = IconWidget::from_name("go-next-symbolic", 16);
            let expanded = IconWidget::from_name("pan-down-symbolic", 16);
            header.add_suffix(chevron.widget());
            header.add_suffix(expanded.widget());
            nested
                .bind_property("visible", expanded.widget(), "visible")
                .sync_create()
                .build();
            nested
                .bind_property("visible", chevron.widget(), "visible")
                .invert_boolean()
                .sync_create()
                .build();
            sections.append(&nested);
            headers.push(header);
            list_boxes.push(list_box);
        }

        // Wire up cross-group selection for each ListBox
        for (i, list_box) in list_boxes.iter().enumerate() {
            let all_boxes: Vec<_> = list_boxes.iter().map(gtk::prelude::ObjectExt::downgrade).collect();
            let selecting = selecting.clone();
            let cb = output_cb.clone();

            list_box.connect_row_selected(move |_, row| {
                if selecting.get() {
                    return;
                }
                if let Some(row) = row {
                    selecting.set(true);
                    for (j, other) in all_boxes.iter().enumerate() {
                        if i != j
                            && let Some(other) = other.upgrade()
                        {
                            other.select_row(gtk::ListBoxRow::NONE);
                        }
                    }
                    selecting.set(false);

                    if let Some(action_row) = row.downcast_ref::<adw::ActionRow>() {
                        let page_id = action_row.widget_name().to_string();
                        let title = action_row.title().to_string();
                        if let Some(ref callback) = *cb.borrow() {
                            callback(SidebarOutput::Selected { page_id, title });
                        }
                    }
                }
            });
        }

        // -- Wire search --
        {
            let index = search_index.clone();
            let results_widget = search_results.root.clone();
            let categories_ref = categories_box.clone();
            let results_ref = Rc::new(search_results);

            // Keyboard navigation: Arrow Down moves focus from search entry to results list,
            // Enter activates the selected result.
            {
                let results_for_keys = results_ref.clone();
                let key_controller = gtk::EventControllerKey::new();
                let search_bar_for_keys = search_bar.clone();
                key_controller.connect_key_pressed(move |_, key, _, _| match key {
                    gtk::gdk::Key::Down => {
                        results_for_keys.focus_first();
                        glib::Propagation::Stop
                    }
                    gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => {
                        if search_bar_for_keys.is_search_mode() {
                            results_for_keys.activate_selected();
                            glib::Propagation::Stop
                        } else {
                            glib::Propagation::Proceed
                        }
                    }
                    _ => glib::Propagation::Proceed,
                });
                search_entry.add_controller(key_controller);
            }

            // Arrow Up on first result row returns focus to search entry.
            {
                let search_entry_for_up = search_entry.clone();
                let results_for_up = results_ref.clone();
                let up_controller = gtk::EventControllerKey::new();
                up_controller.connect_key_pressed(move |_, key, _, _| {
                    if key == gtk::gdk::Key::Up
                        && let Some(selected) = results_for_up.root.selected_row()
                        && selected.index() == 0
                    {
                        search_entry_for_up.grab_focus();
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                });
                results_ref.root.add_controller(up_controller);
            }

            // Wire search entry text changes
            let results_for_search = results_ref.clone();
            search_entry.connect_search_changed(move |entry| {
                let query = entry.text().to_string();
                if query.trim().is_empty() {
                    categories_ref.set_visible(true);
                    results_widget.set_visible(false);
                    results_for_search.clear();
                } else {
                    categories_ref.set_visible(false);
                    results_widget.set_visible(true);

                    let idx = index.borrow();
                    let matches = idx.search(&query);
                    let refs: Vec<SearchResultRef> = matches
                        .iter()
                        .map(|e| SearchResultRef {
                            page_id: e.page_id,
                            page_title: e.page_title.clone(),
                            breadcrumb: e.breadcrumb(),
                            section_title: e.section_title.clone(),
                            input_title: e.input_title.clone(),
                        })
                        .collect();
                    results_for_search.update(&refs);
                }
            });

            // Wire search result selection
            let cb_for_results = output_cb.clone();
            let search_bar_ref = search_bar.downgrade();
            let search_entry_ref = search_entry.downgrade();
            results_ref.connect_output(move |output| {
                let SearchResultsOutput::Selected {
                    page_id,
                    page_title,
                    section_title,
                    input_title,
                } = output;

                // Clear search and dismiss
                if let Some(entry) = search_entry_ref.upgrade() {
                    entry.set_text("");
                }
                if let Some(bar) = search_bar_ref.upgrade() {
                    bar.set_search_mode(false);
                }

                if let Some(ref callback) = *cb_for_results.borrow() {
                    callback(SidebarOutput::SearchSelected {
                        page_id,
                        page_title,
                        section_title,
                        input_title,
                    });
                }
            });

            // The search-entry callbacks own the results for their lifetime.
        }

        let wifi_row = wifi_row_slot.expect("WiFi row must exist in category definitions");
        let wired_row = wired_row_slot.expect("Wired row must exist in category definitions");
        let vpn_row = vpn_row_slot.expect("VPN row must exist in category definitions");

        Self {
            root: container,
            search_bar,
            output_cb,
            wifi_row,
            wired_row,
            vpn_row,
            headers,
            list_boxes,
            search_index,
        }
    }

    /// Show or hide the WiFi category row.
    ///
    /// If hiding and WiFi is currently selected, auto-selects Bluetooth.
    pub fn set_wifi_visible(&self, visible: bool) {
        self.wifi_row.set_visible(visible);
        self.search_index
            .borrow_mut()
            .set_page_visible("wifi", visible);

        if !visible
            && let Some(connectivity_box) = self.list_boxes.first()
            && let Some(selected) = connectivity_box.selected_row()
            && let Some(action_row) = selected.downcast_ref::<adw::ActionRow>()
            && action_row.widget_name() == "wifi"
            && let Some(bt_row) = connectivity_box.row_at_index(0)
        {
            connectivity_box.select_row(Some(&bt_row));
        }
    }

    /// Show or hide the Wired category row.
    ///
    /// If hiding and Wired is currently selected, auto-selects Bluetooth.
    pub fn set_wired_visible(&self, visible: bool) {
        self.wired_row.set_visible(visible);
        self.search_index
            .borrow_mut()
            .set_page_visible("wired", visible);

        if !visible
            && let Some(connectivity_box) = self.list_boxes.first()
            && let Some(selected) = connectivity_box.selected_row()
            && let Some(action_row) = selected.downcast_ref::<adw::ActionRow>()
            && action_row.widget_name() == "wired"
            && let Some(bt_row) = connectivity_box.row_at_index(0)
        {
            connectivity_box.select_row(Some(&bt_row));
        }
    }

    pub fn set_vpn_visible(&self, visible: bool) {
        self.vpn_row.set_visible(visible);
        self.search_index
            .borrow_mut()
            .set_page_visible("vpn", visible);

        if !visible
            && let Some(connectivity_box) = self.list_boxes.first()
            && let Some(selected) = connectivity_box.selected_row()
            && let Some(action_row) = selected.downcast_ref::<adw::ActionRow>()
            && action_row.widget_name() == "vpn"
            && let Some(bt_row) = connectivity_box.row_at_index(0)
        {
            connectivity_box.select_row(Some(&bt_row));
        }
    }

    /// Programmatically navigate to the sidebar row for the given page ID.
    ///
    /// Must be called AFTER `connect_output` is registered so that the output
    /// callback fires and both the stack and the content header title update.
    /// If the row is already selected (e.g. "bluetooth" on first launch), GTK
    /// will not re-emit `row-selected`, making this effectively a no-op.
    fn expand_only(&self, selected: &gtk::ListBox) {
        for (header, list) in self.headers.iter().zip(&self.list_boxes) {
            if list == selected {
                header.add_css_class("active-category");
            } else {
                header.remove_css_class("active-category");
            }
            if let Some(row) = list.parent() {
                row.set_visible(list == selected);
            }
        }
    }

    pub fn navigate_to(&self, page_id: &str) {
        for (header, list_box) in self.headers.iter().zip(&self.list_boxes) {
            if header.widget_name() == page_id {
                self.expand_only(list_box);
                for b in &self.list_boxes {
                    b.unselect_all();
                }
                if let Some(cb) = self.output_cb.borrow().as_ref() {
                    cb(SidebarOutput::Selected {
                        page_id: page_id.into(),
                        title: header.title().into(),
                    });
                }
                return;
            }
            let mut idx = 0;
            while let Some(row) = list_box.row_at_index(idx) {
                if let Some(action_row) = row.downcast_ref::<adw::ActionRow>()
                    && action_row.widget_name() == page_id
                {
                    self.expand_only(list_box);
                    list_box.select_row(Some(&row));
                    return;
                }
                idx += 1;
            }
        }
    }

    /// Register a callback for sidebar output events.
    pub fn connect_output<F: Fn(SidebarOutput) + 'static>(&self, callback: F) {
        *self.output_cb.borrow_mut() = Some(Box::new(callback));
    }
}
