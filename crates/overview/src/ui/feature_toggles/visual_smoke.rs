//! Visual smoke tests for the feature-toggle menu widgets.
//!
//! Renders the real widgets with sample props into an offscreen window and
//! saves a screenshot as PNG under `target/visual-smoke/` so the pilot's
//! visual contract (spacing, CSS classes, spinner, icons, switch) can be
//! verified without a running compositor.
//!
//! Gated behind `WAFT_VISUAL_SMOKE=1`; plain `cargo test` skips the PNG
//! capture. Run headlessly via Broadway:
//!
//! ```sh
//! XDG_RUNTIME_DIR=target/visual-smoke/xdg gtk4-broadwayd :5 &
//! GDK_BACKEND=broadway BROADWAY_DISPLAY=:5 WAFT_VISUAL_SMOKE=1 \
//!     cargo test -p waft-overview visual_smoke -- --nocapture
//! ```

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_ui_gtk::icons::Icon;

use super::menu_button::{FeatureToggleMenuButton, FeatureToggleMenuButtonProps};
use super::menu_info_row::{FeatureToggleMenuInfoRow, FeatureToggleMenuInfoRowProps};
use super::menu_settings::{FeatureToggleMenuSettingsButton, FeatureToggleMenuSettingsButtonProps};

fn output_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/visual-smoke")
}

fn init_adw() -> bool {
    static INIT: std::sync::Once = std::sync::Once::new();
    static READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    INIT.call_once(|| {
        let ok = adw::init().is_ok();
        if !ok {
            println!(
                "init_adw failed; default display present: {}",
                gtk::gdk::Display::default().is_some()
            );
        }
        READY.store(ok, std::sync::atomic::Ordering::Relaxed);
    });
    READY.load(std::sync::atomic::Ordering::Relaxed)
}

fn pump(duration_ms: u64) {
    let ctx = glib::MainContext::default();
    let done = Rc::new(Cell::new(false));
    glib::timeout_add_local(std::time::Duration::from_millis(duration_ms), {
        let done = Rc::clone(&done);
        move || {
            done.set(true);
            glib::ControlFlow::Break
        }
    });
    while !done.get() {
        ctx.iteration(true);
    }
}

/// Snapshot the window subtree into a PNG via `WidgetPaintable`.
///
/// Empirics on Broadway: the snapshot yields a render node reliably only while
/// the surface's frame clock has not yet delivered a frame, so pump with
/// non-blocking iterations (mapping only, no frame callbacks) first.
fn pump_without_frames(iterations: usize) {
    let ctx = glib::MainContext::default();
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

/// Find a `gtk::Spinner` anywhere below `widget`.
fn find_spinner(widget: &gtk::Widget) -> Option<gtk::Spinner> {
    if let Ok(spinner) = widget.clone().downcast::<gtk::Spinner>() {
        return Some(spinner);
    }
    if let Ok(button) = widget.clone().downcast::<gtk::Button>()
        && let Some(child) = button.child()
    {
        return find_spinner(&child);
    }
    let Ok(container) = widget.clone().downcast::<gtk::Box>() else {
        return None;
    };
    for child in container
        .observe_children()
        .iter::<glib::Object>()
        .flatten()
    {
        let Some(child_widget) = child.downcast::<gtk::Widget>().ok() else {
            continue;
        };
        if let Some(found) = find_spinner(&child_widget) {
            return Some(found);
        }
    }
    None
}

fn smoke_menu_rows() {
    if std::env::var("WAFT_VISUAL_SMOKE").as_deref() != Ok("1") || !init_adw() {
        return;
    }
    crate::ui::main_window::MainWindowWidget::apply_css();

    let out_dir = output_dir();
    std::fs::create_dir_all(&out_dir).expect("create output dir");

    // Opaque backdrop so screenshots are readable; the app CSS makes the
    // layer-shell window transparent.
    let provider = gtk::CssProvider::new();
    provider.load_from_data("window { background: #242432; }");
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("display"),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
    );

    // Sensitive, working=false: bright text, no spinner, switch shown ON.
    let enabled = FeatureToggleMenuButton::build(&FeatureToggleMenuButtonProps {
        disabled: false,
        name: "Bluetooth".to_string(),
        working: false,
        primary_icon: vec![Icon::parse("bluetooth-symbolic")],
        secondary_icon: vec![Icon::parse("system-search-symbolic")],
        visible: true,
        switch_active: Some(true),
    });
    enabled.connect_output(|_out| {});

    // Disabled while working: dimmed text, spinner shown, switch OFF.
    let working = FeatureToggleMenuButton::build(&FeatureToggleMenuButtonProps {
        disabled: true,
        name: "Wi-Fi".to_string(),
        working: true,
        primary_icon: vec![Icon::parse("network-wireless-symbolic")],
        secondary_icon: vec![],
        visible: true,
        switch_active: Some(false),
    });

    // visible=false: row absent from the screenshot.
    let hidden = FeatureToggleMenuButton::build(&FeatureToggleMenuButtonProps {
        disabled: false,
        name: "Hidden".to_string(),
        working: false,
        primary_icon: vec![],
        secondary_icon: vec![],
        visible: false,
        switch_active: None,
    });

    let info_row = FeatureToggleMenuInfoRow::build(&FeatureToggleMenuInfoRowProps {
        label: "Connection".to_string(),
        value: "headphones-ctl".to_string(),
    });

    let settings = FeatureToggleMenuSettingsButton::build(&FeatureToggleMenuSettingsButtonProps {
        label: "Settings".to_string(),
        visible: true,
    });

    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    column.set_margin_top(12);
    column.set_margin_bottom(12);
    column.set_margin_start(12);
    column.set_margin_end(12);
    for widget in [
        enabled.widget(),
        working.widget(),
        hidden.widget(),
        info_row.widget(),
        settings.widget(),
    ] {
        column.append(&widget);
    }

    let window = gtk::Window::new();
    window.set_default_size(460, 320);
    window.set_child(Some(&column));
    window.present();
    pump_without_frames(30);

    let _ = &info_row;
    let _ = &settings;

    // Props -> widget contract assertions.
    assert!(enabled.widget().is_visible());
    assert!(enabled.widget().is_sensitive());
    assert!(!working.widget().is_sensitive());
    assert!(!hidden.widget().is_visible());

    // Spinner: spinning and visible exactly while `working`.
    let spinner = find_spinner(working.widget().as_ref()).expect("working row contains a spinner");
    assert!(spinner.is_spinning() && spinner.is_visible());
    if let Some(s) = find_spinner(enabled.widget().as_ref()) {
        assert!(!s.is_visible());
    }

    // Static screenshot before any frame ticks (deterministic).
    let png = out_dir.join("feature_toggle_menu_rows.png");
    snapshot_window(&window, &png).expect("capture smoke screenshot");

    // Best-effort animated screenshot: after real frames the snapshot path is
    // flaky (usually mid-frame), so try a few boundaries and keep it if one
    // lands — the spinner arc should be visible there.
    pump(600);
    let animated = out_dir.join("feature_toggle_menu_rows_animated.png");
    for _ in 0..4 {
        pump(20);
        if snapshot_window(&window, &animated).is_ok() {
            break;
        }
    }
}

fn smoke_stage3_widgets() {
    if std::env::var("WAFT_VISUAL_SMOKE").as_deref() != Ok("1") || !init_adw() {
        return;
    }
    crate::ui::main_window::MainWindowWidget::apply_css();

    let out_dir = output_dir();
    std::fs::create_dir_all(&out_dir).expect("create output dir");

    let provider = gtk::CssProvider::new();
    provider.load_from_data("window { background: #242432; }");
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("display"),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
    );

    use waft_ui_gtk::widgets::connection_row::{
        ConnectionRow, ConnectionRowOutput, ConnectionRowProps,
    };
    use waft_ui_gtk::widgets::drop_zone::{DropZone, DropZoneProps};
    use waft_ui_gtk::widgets::info_card::InfoCardWidget;
    use waft_ui_gtk::widgets::menu_chevron::{MenuChevronProps, MenuChevronWidget};
    use waft_ui_gtk::widgets::slider::{SliderRenderOutput, SliderRenderProps, SliderWidget};
    use waft_ui_gtk::widgets::toggle_button::{ToggleButtonProps, ToggleButtonWidget};

    // Idle row: icon + name + switch ON.
    let idle = ConnectionRow::build(&ConnectionRowProps {
        name: "kiwi".to_string(),
        active: true,
        transitioning: false,
        icon: Some("network-vpn-symbolic".to_string()),
    });
    idle.connect_output(|_out: ConnectionRowOutput| {});

    // Transitioning row: spinner shown, button insensitive, switch OFF.
    let transitioning = ConnectionRow::build(&ConnectionRowProps {
        name: "connecting-to-work-vpn-with-a-very-long-name".to_string(),
        active: false,
        transitioning: true,
        icon: None,
    });

    let card = InfoCardWidget::new("weather-clear-symbolic", "12°C", Some("Partly cloudy"));
    card.set_title("13°C");

    let slider = SliderWidget::build(&SliderRenderProps {
        icon: "brightness-display-symbolic".to_string(),
        value: 0.65,
        disabled: false,
        expandable: true,
        expanded: false,
    });
    slider.connect_output(|_out: SliderRenderOutput| {});

    let toggled_on = ToggleButtonWidget::new(ToggleButtonProps {
        icon: "starred-symbolic".to_string(),
        active: true,
    });

    let chevron_expanded = MenuChevronWidget::build(&MenuChevronProps { expanded: true });
    let chevron_closed = MenuChevronWidget::build(&MenuChevronProps { expanded: false });

    let drop_zone = DropZone::new(&DropZoneProps {
        index: 2,
        visible: true,
        hover: false,
    });

    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.set_margin_top(12);
    column.set_margin_bottom(12);
    column.set_margin_start(12);
    column.set_margin_end(12);
    for widget in [
        idle.widget(),
        transitioning.widget(),
        card.widget(),
        slider.widget(),
        toggled_on.widget(),
        chevron_closed.widget(),
        chevron_expanded.widget(),
        drop_zone.root.clone(),
    ] {
        column.append(&widget);
    }

    let window = gtk::Window::new();
    window.set_default_size(460, 360);
    window.set_child(Some(&column));
    window.present();
    pump_without_frames(30);

    // Props -> widget contract assertions.
    assert!(idle.widget().is_sensitive());
    assert!(!transitioning.widget().is_sensitive());
    drop_zone.set_hover(true);
    drop_zone.set_visible(false);
    assert!(!drop_zone.root.has_css_class("visible"));
    assert!(drop_zone.root.has_css_class("hover"));
    let _ = &toggled_on;
    let _ = &chevron_closed;
    let _ = &chevron_expanded;

    let png = out_dir.join("stage3_widgets.png");
    snapshot_window(&window, &png).expect("capture stage 3 smoke screenshot");
}

/// Single GTK entry point: GTK widgets must be touched from one thread only,
/// so all captures run sequentially in this one test (see components/mod.rs).
#[test]
fn visual_smoke() {
    if std::env::var("WAFT_VISUAL_SMOKE").as_deref() != Ok("1") || !init_adw() {
        return;
    }
    smoke_menu_rows();
    smoke_stage3_widgets();
    smoke_stage4_widgets();
}

fn smoke_stage4_widgets() {
    crate::ui::main_window::MainWindowWidget::apply_css();

    let out_dir = output_dir();
    std::fs::create_dir_all(&out_dir).expect("create output dir");

    let provider = gtk::CssProvider::new();
    provider.load_from_data("window { background: #242432; }");
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("display"),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
    );

    use waft_protocol::Urn;
    use waft_protocol::entity::audio::AudioDeviceKind;
    use waft_ui_gtk::audio::device_row::{
        AudioDeviceRow, AudioDeviceRowOutput, AudioDeviceRowProps,
    };
    use waft_ui_gtk::audio::slider_menu::{
        AudioSliderDevice, AudioSliderMenu, AudioSliderMenuOutput, AudioSliderMenuProps,
    };
    use waft_ui_gtk::backup::method_row::{
        BackupMethodRow, BackupMethodRowOutput, BackupMethodRowProps,
    };
    use waft_ui_gtk::bluetooth::device_row::{
        BluetoothDeviceRow, BluetoothDeviceRowOutput, BluetoothDeviceRowProps,
    };
    use waft_ui_gtk::widgets::app_result_row::{AppResultRowProps, ResultKind};
    use waft_ui_gtk::widgets::countdown_bar::CountdownBarWidget;
    use waft_ui_gtk::widgets::feature_toggle::{
        FeatureToggleOutput, FeatureToggleProps, FeatureToggleWidget,
    };
    use waft_ui_gtk::widgets::search_result_list::{
        SearchResultListOutput, SearchResultListProps, SearchResultListWidget,
    };
    use waft_ui_gtk::widgets::status_cycle_button::{StatusCycleButtonWidget, StatusOption};

    fn app_item(name: &str) -> AppResultRowProps {
        AppResultRowProps {
            name: name.to_string(),
            icon: "application-x-executable-symbolic".to_string(),
            kind: ResultKind::App,
            highlight_markup: None,
            subtitle: None,
        }
    }

    // Feature toggle: active, with details, expandable, menu closed.
    let toggle = FeatureToggleWidget::new(
        FeatureToggleProps {
            active: true,
            busy: false,
            details: Some("Connected to headphones-ctl".to_string()),
            expandable: true,
            icon: "bluetooth-symbolic".to_string(),
            title: "Bluetooth".to_string(),
            menu_id: Some("smoke::bt".to_string()),
            expanded: false,
        },
        None,
    );
    toggle.connect_output(|_out: FeatureToggleOutput| {});

    // Audio slider menu with two devices, one active.
    let menu = AudioSliderMenu::build(&AudioSliderMenuProps {
        icon: "audio-volume-high-symbolic".to_string(),
        value: 0.42,
        disabled: false,
        expandable: true,
        expanded: false,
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
    menu.connect_output(|_out: AudioSliderMenuOutput| {});

    // Search result list with three rows, second selected.
    let list = SearchResultListWidget::build(&SearchResultListProps {
        items: vec![app_item("Firefox"), app_item("Files"), app_item("Terminal")],
        selected: 1,
    });
    list.connect_output(|_out: SearchResultListOutput| {});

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
            StatusOption {
                id: "cs".to_string(),
                label: "CS".to_string(),
            },
        ],
    );
    cycle.connect_output(|_out| {});

    let bt_row = BluetoothDeviceRow::build(&BluetoothDeviceRowProps {
        device_type: "headphones".to_string(),
        name: "WH-1000XM4".to_string(),
        battery_icon: Some(waft_ui_gtk::bluetooth::device_row::battery_icon_name(80).to_string()),
        connected: true,
        transitioning: false,
    });
    bt_row.connect_output(|_out: BluetoothDeviceRowOutput| {});

    let method_row = BackupMethodRow::build(&BackupMethodRowProps {
        icon: "folder-remote-symbolic".to_string(),
        name: "Syncthing".to_string(),
        enabled: true,
    });
    method_row.connect_output(|_out: BackupMethodRowOutput| {});

    let countdown = CountdownBarWidget::new(10_000);
    countdown.start();

    let audio_row = AudioDeviceRow::build(&AudioDeviceRowProps {
        device_type: "speaker".to_string(),
        connection_type: Some("usb".to_string()),
        kind: AudioDeviceKind::Output,
        name: "USB Speakers".to_string(),
        active: false,
    });
    audio_row.connect_output(|_out: AudioDeviceRowOutput| {});

    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.set_margin_top(12);
    column.set_margin_bottom(12);
    column.set_margin_start(12);
    column.set_margin_end(12);
    for widget in [
        toggle.widget(),
        menu.widget(),
        list.widget(),
        cycle.widget(),
        bt_row.widget(),
        method_row.widget(),
        audio_row.widget(),
        countdown.root(),
    ] {
        column.append(&widget);
    }

    let window = gtk::Window::new();
    window.set_default_size(480, 520);
    window.set_child(Some(&column));
    window.present();
    pump_without_frames(30);

    // Props -> widget contract assertions.
    assert!(toggle.widget().has_css_class("active"));
    assert!(toggle.widget().has_css_class("has-details"));
    assert!(toggle.widget().has_css_class("expandable"));
    assert!(!toggle.widget().has_css_class("expanded"));
    let _ = &cycle;

    let png = out_dir.join("stage4_widgets.png");
    snapshot_window(&window, &png).expect("capture stage 4 smoke screenshot");
}
