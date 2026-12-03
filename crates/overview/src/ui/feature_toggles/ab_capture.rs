//! A/B pixel-diff capture harness for the VDOM removal.
//!
//! This file is intentionally tree-agnostic: the identical file is placed in
//! a pre-conversion worktree (old, vdom-based widgets) and in the current
//! tree (new, dumb widgets). Both render the same widgets with the same
//! props into the same window layout and capture one PNG each; a gated
//! compare test then reports differing pixels.
//!
//! ```sh
//! # old worktree (at the pre-conversion commit):
//! WAFT_AB_CAPTURE=1 WAFT_AB_OUT=/abs/target/ab/ab_old.png cargo test -p waft-overview ab_capture
//! # current tree:
//! WAFT_AB_CAPTURE=1 WAFT_AB_OUT=/abs/target/ab/ab_new.png cargo test -p waft-overview ab_capture
//! # compare:
//! WAFT_AB_COMPARE=1 WAFT_OLD_PNG=... WAFT_NEW_PNG=... cargo test -p waft-overview ab_compare
//! ```
//!
//! Determinism rules for byte-equality: all state goes through build props
//! (revealers/chevrons render their initial state fully revealed without
//! animating), nothing time-dependent is started (countdown never started),
//! and captures use the frozen-clock path (spinners render empty in both
//! trees identically).
//!
//! Old-tree copies (pre-conversion commits) additionally need
//! `use waft_ui_gtk::vdom::Component;` after the imports so the vdom-era
//! `::build`/`.update` trait methods resolve; this tree has no vdom module.

#![allow(unused_imports)]

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

fn init_adw() -> bool {
    static INIT: std::sync::Once = std::sync::Once::new();
    static READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    INIT.call_once(|| {
        let ok = adw::init().is_ok() || gtk::gdk::Display::default().is_some();
        READY.store(ok, std::sync::atomic::Ordering::Relaxed);
    });
    READY.load(std::sync::atomic::Ordering::Relaxed)
}

fn pump_without_frames(iterations: usize) {
    let ctx = gtk::glib::MainContext::default();
    for _ in 0..iterations {
        ctx.iteration(false);
    }
}

fn snapshot_window(window: &gtk::Window, path: &std::path::Path) -> Result<(), String> {
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let (w, h) = (window.width() as f64, window.height() as f64);
    if w <= 0.0 || h <= 0.0 {
        return Err(format!("no allocation ({w}x{h})"));
    }
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, w, h);
    let Some(node) = snapshot.to_node() else {
        return Err("empty render node".to_string());
    };
    let renderer = window.renderer().ok_or("no window renderer")?;
    let texture = renderer.render_texture(&node, None);
    texture.save_to_png(path).map_err(|e| e.to_string())?;
    println!("saved {} ({}x{})", path.display(), w as i32, h as i32);
    Ok(())
}

fn out_path() -> std::path::PathBuf {
    std::env::var("WAFT_AB_OUT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ab/ab.png")
        })
}

fn exp_out_path() -> std::path::PathBuf {
    let p = out_path().to_string_lossy().to_string();
    std::path::PathBuf::from(p.replace(".png", "_expansion.png"))
}

#[test]
fn ab_capture_all() {
    if std::env::var("WAFT_AB_CAPTURE").as_deref() != Ok("1") || !init_adw() {
        return;
    }
    crate::ui::main_window::MainWindowWidget::apply_css();

    let provider = gtk::CssProvider::new();
    provider.load_from_data("window { background: #242432; }");
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("display"),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
    );

    use waft_protocol::Urn;
    use waft_protocol::entity::audio::AudioDeviceKind;
    use waft_ui_gtk::audio::device_row::{AudioDeviceRow, AudioDeviceRowProps};
    use waft_ui_gtk::audio::slider_menu::{
        AudioSliderDevice, AudioSliderMenu, AudioSliderMenuProps,
    };
    use waft_ui_gtk::backup::method_row::{BackupMethodRow, BackupMethodRowProps};
    use waft_ui_gtk::bluetooth::device_row::{BluetoothDeviceRow, BluetoothDeviceRowProps};
    use waft_ui_gtk::widgets::connection_row::{ConnectionRow, ConnectionRowProps};
    use waft_ui_gtk::widgets::countdown_bar::CountdownBarWidget;
    use waft_ui_gtk::widgets::drop_zone::{DropZone, DropZoneProps};
    use waft_ui_gtk::widgets::feature_toggle::{FeatureToggleProps, FeatureToggleWidget};
    use waft_ui_gtk::widgets::info_card::InfoCardWidget;
    use waft_ui_gtk::widgets::menu_chevron::{MenuChevronProps, MenuChevronWidget};
    use waft_ui_gtk::widgets::search_result_list::{SearchResultListProps, SearchResultListWidget};
    use waft_ui_gtk::widgets::slider::{SliderRenderProps, SliderWidget};
    use waft_ui_gtk::widgets::status_cycle_button::{StatusCycleButtonWidget, StatusOption};
    use waft_ui_gtk::widgets::toggle_button::{ToggleButtonProps, ToggleButtonWidget};

    // -- stage 1: feature-toggle menu rows ---------------------------------
    use waft_ui_gtk::icons::Icon;
    let enabled = crate::ui::feature_toggles::menu_button::FeatureToggleMenuButton::build(
        &crate::ui::feature_toggles::menu_button::FeatureToggleMenuButtonProps {
            disabled: false,
            name: "Bluetooth".to_string(),
            working: false,
            primary_icon: vec![Icon::parse("bluetooth-symbolic")],
            secondary_icon: vec![Icon::parse("system-search-symbolic")],
            visible: true,
            switch_active: Some(true),
        },
    );
    let working = crate::ui::feature_toggles::menu_button::FeatureToggleMenuButton::build(
        &crate::ui::feature_toggles::menu_button::FeatureToggleMenuButtonProps {
            disabled: true,
            name: "Wi-Fi".to_string(),
            working: true,
            primary_icon: vec![Icon::parse("network-wireless-symbolic")],
            secondary_icon: vec![],
            visible: true,
            switch_active: Some(false),
        },
    );
    let hidden = crate::ui::feature_toggles::menu_button::FeatureToggleMenuButton::build(
        &crate::ui::feature_toggles::menu_button::FeatureToggleMenuButtonProps {
            disabled: false,
            name: "Hidden".to_string(),
            working: false,
            primary_icon: vec![],
            secondary_icon: vec![],
            visible: false,
            switch_active: None,
        },
    );
    let info_row = crate::ui::feature_toggles::menu_info_row::FeatureToggleMenuInfoRow::build(
        &crate::ui::feature_toggles::menu_info_row::FeatureToggleMenuInfoRowProps {
            label: "Connection".to_string(),
            value: "headphones-ctl".to_string(),
        },
    );
    let settings_btn =
        crate::ui::feature_toggles::menu_settings::FeatureToggleMenuSettingsButton::build(
            &crate::ui::feature_toggles::menu_settings::FeatureToggleMenuSettingsButtonProps {
                label: "Settings".to_string(),
                visible: true,
            },
        );

    // -- stage 2: overview bluetooth device row -----------------------------
    let bt_device = crate::ui::feature_toggles::bluetooth_device::BluetoothDeviceRow::build(
        &crate::ui::feature_toggles::bluetooth_device::BluetoothDeviceRowProps {
            device_type: "headphones".to_string(),
            name: "WH-1000XM4".to_string(),
            connected: true,
            power: Some(80),
            transitioning: false,
        },
    );

    // -- stage 3: waft-ui-gtk leaf widgets ----------------------------------
    let chevron_closed = MenuChevronWidget::build(&MenuChevronProps { expanded: false });
    let chevron_expanded = MenuChevronWidget::build(&MenuChevronProps { expanded: true });

    let idle_row = ConnectionRow::build(&ConnectionRowProps {
        name: "kiwi".to_string(),
        active: true,
        transitioning: false,
        icon: Some("network-vpn-symbolic".to_string()),
    });
    let transitioning_row = ConnectionRow::build(&ConnectionRowProps {
        name: "connecting-to-work-vpn-with-a-very-long-name".to_string(),
        active: false,
        transitioning: true,
        icon: None,
    });

    let card = InfoCardWidget::new("weather-clear-symbolic", "13°C", Some("Partly cloudy"));

    let slider_collapsed = SliderWidget::build(&SliderRenderProps {
        icon: "brightness-display-symbolic".to_string(),
        value: 0.65,
        disabled: false,
        expandable: true,
        expanded: false,
    });
    let slider_expanded = SliderWidget::build(&SliderRenderProps {
        icon: "audio-volume-high-symbolic".to_string(),
        value: 0.3,
        disabled: true,
        expandable: true,
        expanded: true,
    });

    let toggled_on = ToggleButtonWidget::new(ToggleButtonProps {
        icon: "starred-symbolic".to_string(),
        active: true,
    });

    let drop_zone = DropZone::new(&DropZoneProps {
        index: 2,
        visible: true,
        hover: true,
    });

    // -- stage 4: composed widgets ------------------------------------------
    let toggle_idle = FeatureToggleWidget::new(
        FeatureToggleProps {
            active: false,
            busy: true,
            details: None,
            expandable: true,
            icon: "microphone-sensitivity-muted-symbolic".to_string(),
            title: "Microphone".to_string(),
            menu_id: Some("ab::mic".to_string()),
            expanded: true,
        },
        None,
    );
    let toggle_active = FeatureToggleWidget::new(
        FeatureToggleProps {
            active: true,
            busy: false,
            details: Some("Connected to headphones-ctl".to_string()),
            expandable: true,
            icon: "bluetooth-symbolic".to_string(),
            title: "Bluetooth".to_string(),
            menu_id: Some("ab::bt".to_string()),
            expanded: false,
        },
        None,
    );

    let cycle = StatusCycleButtonWidget::new(
        "us",
        "input-keyboard-symbolic",
        &[
            StatusOption {
                id: "us".to_string(),
                label: "US".to_string(),
            },
            StatusOption {
                id: "de".to_string(),
                label: "DE".to_string(),
            },
        ],
    );

    let countdown = CountdownBarWidget::new(10_000);

    let app_item = |name: &str| waft_ui_gtk::widgets::app_result_row::AppResultRowProps {
        name: name.to_string(),
        icon: "application-x-executable-symbolic".to_string(),
        kind: waft_ui_gtk::widgets::app_result_row::ResultKind::App,
        highlight_markup: None,
        subtitle: None,
    };
    let list = SearchResultListWidget::build(&SearchResultListProps {
        items: vec![
            waft_ui_gtk::widgets::app_result_row::AppResultRowProps {
                highlight_markup: Some("Fir<b>e</b>fox".to_string()),
                subtitle: Some("web-browser.desktop".to_string()),
                ..app_item("Firefox")
            },
            app_item("Files"),
            app_item("Terminal"),
        ],
        selected: 1,
    });

    let menu = AudioSliderMenu::build(&AudioSliderMenuProps {
        icon: "audio-volume-high-symbolic".to_string(),
        value: 0.42,
        disabled: false,
        expandable: true,
        expanded: true,
        devices: vec![
            AudioSliderDevice {
                urn: Urn::parse("audio/audio-device/builtin").expect("urn"),
                props: AudioDeviceRowProps {
                    device_type: "headphones".to_string(),
                    connection_type: None,
                    kind: AudioDeviceKind::Output,
                    name: "Built-in Speakers".to_string(),
                    active: true,
                },
            },
            AudioSliderDevice {
                urn: Urn::parse("audio/audio-device/usb").expect("urn"),
                props: AudioDeviceRowProps {
                    device_type: "headset".to_string(),
                    connection_type: Some("bluetooth".to_string()),
                    kind: AudioDeviceKind::Output,
                    name: "USB Headset".to_string(),
                    active: false,
                },
            },
        ],
    });

    let bt_row = BluetoothDeviceRow::build(&BluetoothDeviceRowProps {
        device_type: "headphones".to_string(),
        name: "WH-1000XM4".to_string(),
        battery_icon: Some(waft_ui_gtk::bluetooth::device_row::battery_icon_name(80).to_string()),
        connected: true,
        transitioning: false,
    });

    let method_row = BackupMethodRow::build(&BackupMethodRowProps {
        icon: "folder-remote-symbolic".to_string(),
        name: "Syncthing".to_string(),
        enabled: true,
    });

    let audio_row = AudioDeviceRow::build(&AudioDeviceRowProps {
        device_type: "speaker".to_string(),
        connection_type: Some("usb".to_string()),
        kind: AudioDeviceKind::Output,
        name: "USB Speakers".to_string(),
        active: false,
    });

    // -- stage 5: agenda + calendar rows ------------------------------------
    use crate::ui::agenda::agenda_details::{AgendaDetailsComponent, AgendaDetailsProps};
    use crate::ui::calendar::day_cell::{DayCellComponent, DayCellProps};
    let agenda_details = AgendaDetailsComponent::build(&AgendaDetailsProps {
        location: Some("Meeting room 2, second floor".to_string()),
        attendees: vec![
            (
                "alice@example.com".to_string(),
                Some("Alice".to_string()),
                waft_protocol::entity::calendar::AttendeeStatus::Accepted,
            ),
            (
                "bob@example.com".to_string(),
                None,
                waft_protocol::entity::calendar::AttendeeStatus::Tentative,
            ),
        ],
        description: Some("<p>Quarterly <b>sync</b> about everything.</p>".to_string()),
    });
    let details_empty = AgendaDetailsComponent::build(&AgendaDetailsProps {
        location: None,
        attendees: vec![],
        description: None,
    });
    let day_cells: Vec<_> = [
        DayCellProps {
            day: 3,
            current_month: true,
            today: true,
            selected: true,
            event_count: 2,
        },
        DayCellProps {
            day: 4,
            current_month: false,
            today: false,
            selected: false,
            event_count: 0,
        },
        DayCellProps {
            day: 17,
            current_month: true,
            today: false,
            selected: false,
            event_count: 5,
        },
        DayCellProps {
            day: 28,
            current_month: true,
            today: false,
            selected: false,
            event_count: 0,
        },
    ]
    .iter()
    .map(|props| {
        let cell = DayCellComponent::build(props);
        cell.connect_output(|_out| {});
        cell
    })
    .collect();

    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.set_margin_top(12);
    column.set_margin_bottom(12);
    column.set_margin_start(12);
    column.set_margin_end(12);
    for widget in [
        enabled.widget(),
        working.widget(),
        hidden.widget(),
        info_row.widget(),
        settings_btn.widget(),
        bt_device.widget(),
        chevron_closed.widget(),
        chevron_expanded.widget(),
        idle_row.widget(),
        transitioning_row.widget(),
        card.widget(),
        slider_collapsed.widget(),
        slider_expanded.widget(),
        toggled_on.widget(),
        drop_zone.root.clone(),
        toggle_idle.widget(),
        toggle_active.widget(),
        cycle.widget(),
        countdown.root(),
        list.widget(),
        menu.widget(),
        bt_row.widget(),
        method_row.widget(),
        audio_row.widget(),
        agenda_details.widget(),
        details_empty.widget(),
    ] {
        column.append(&widget);
    }
    for cell in &day_cells {
        column.append(&cell.widget());
    }

    let window = gtk::Window::new();
    window.set_default_size(520, 1100);
    window.set_child(Some(&column));
    window.present();
    pump_without_frames(30);

    let png = out_path();
    if let Some(parent) = png.parent() {
        std::fs::create_dir_all(parent).expect("create ab dir");
    }
    snapshot_window(&window, &png).expect("ab capture failed");

    // -- expansion context ---------------------------------------------------
    // Second window, deliberately taller than its content, with an
    // explicitly vexpanding column. Widgets with unset vexpand inherit the
    // expansion and stretch; the vdom reconciler blocked inheritance with
    // explicit false, so the converted widgets must too. This catches
    // missing expand flags that the natural-size window above cannot see.
    // Fresh instances: a widget can only live in one parent.
    #[allow(clippy::redundant_clone)]
    let exp_widgets: Vec<gtk::Widget> = vec![
        FeatureToggleWidget::new(
            FeatureToggleProps {
                active: true,
                busy: false,
                details: Some("Connected to headphones-ctl".to_string()),
                expandable: true,
                icon: "bluetooth-symbolic".to_string(),
                title: "Bluetooth".to_string(),
                menu_id: Some("ab::bt".to_string()),
                expanded: false,
            },
            None,
        )
        .widget(),
        SliderWidget::build(&SliderRenderProps {
            icon: "brightness-display-symbolic".to_string(),
            value: 0.65,
            disabled: false,
            expandable: true,
            expanded: false,
        })
        .widget(),
        ConnectionRow::build(&ConnectionRowProps {
            name: "kiwi".to_string(),
            active: true,
            transitioning: false,
            icon: Some("network-vpn-symbolic".to_string()),
        })
        .widget(),
        InfoCardWidget::new("weather-clear-symbolic", "13°C", Some("Partly cloudy")).widget(),
        AudioSliderMenu::build(&AudioSliderMenuProps {
            icon: "audio-volume-high-symbolic".to_string(),
            value: 0.42,
            disabled: false,
            expandable: true,
            expanded: true,
            devices: vec![],
        })
        .widget(),
        StatusCycleButtonWidget::new(
            "us",
            "input-keyboard-symbolic",
            &[
                StatusOption {
                    id: "us".to_string(),
                    label: "US".to_string(),
                },
                StatusOption {
                    id: "de".to_string(),
                    label: "DE".to_string(),
                },
            ],
        )
        .widget(),
        BackupMethodRow::build(&BackupMethodRowProps {
            icon: "folder-remote-symbolic".to_string(),
            name: "Syncthing".to_string(),
            enabled: true,
        })
        .widget(),
        DayCellComponent::build(&DayCellProps {
            day: 3,
            current_month: true,
            today: true,
            selected: true,
            event_count: 2,
        })
        .widget(),
    ];

    let exp_column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    exp_column.set_margin_top(12);
    exp_column.set_margin_bottom(12);
    exp_column.set_margin_start(12);
    exp_column.set_margin_end(12);
    exp_column.set_vexpand(true);
    // Force the column's allocation taller than the content (and than the
    // Broadway screen): the height request makes GTK allocate 1400px and clip
    // the overflow, so the spare space is distributed to vexpanding children
    // no matter the window/screen size.
    exp_column.set_height_request(1400);
    for widget in &exp_widgets {
        exp_column.append(widget);
    }

    let exp_window = gtk::Window::new();
    exp_window.set_default_size(520, 760);
    exp_window.set_child(Some(&exp_column));
    exp_window.present();
    pump_without_frames(30);

    let exp_png = exp_out_path();
    if let Some(parent) = exp_png.parent() {
        std::fs::create_dir_all(parent).expect("create ab dir");
    }
    snapshot_window(&exp_window, &exp_png).expect("ab expansion capture failed");
}
