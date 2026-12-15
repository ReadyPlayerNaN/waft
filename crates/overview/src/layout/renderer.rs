//! Layout renderer -- converts a LayoutNode tree into a GTK widget tree.
//!
//! Handles purpose-built entity components (`LayoutNode::Component`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use log::{debug, warn};
use waft_ui_gtk::icons::IconWidget;

/// Type alias for rebuild callback slot to reduce complexity.
type RebuildSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

use crate::calendar_selection::CalendarSelectionStore;
use crate::components::agenda::AgendaComponent;
use crate::components::audio_sliders::AudioSlidersComponent;
use crate::components::battery::BatteryComponent;
use crate::components::brightness_sliders::BrightnessSlidersComponent;
use crate::components::calendar::CalendarComponent;
use crate::components::clock::ClockComponent;
use crate::components::events::EventsComponent;
use crate::components::keyboard_layout::KeyboardLayoutComponent;
use crate::components::notification_list::NotificationsComponent;
use crate::components::providers::ProvidersComponent;
use crate::components::right_column_stack::RightColumnStackComponent;
use crate::components::work_hours::WorkHoursComponent;
use crate::components::session_actions::SessionActionsComponent;
use crate::components::settings_button::SettingsButtonComponent;
use crate::components::system_actions::SystemActionsComponent;
use crate::components::toggles::backup::BackupToggle;
use crate::components::toggles::bluetooth::BluetoothToggles;
use crate::components::toggles::activity::activity_toggle;
use crate::components::toggles::caffeine::caffeine_toggle;
use crate::components::toggles::dark_mode::dark_mode_toggle;
use crate::components::toggles::dnd::dnd_toggle;
use crate::components::toggles::network::{
    TetheringToggles, VpnToggles, WifiToggles, WiredToggles, airplane_toggle,
};
use crate::components::toggles::night_light::night_light_toggle;
use crate::components::toggles::power_profiles::PowerProfilesToggle;
use crate::components::toggles::wallpaper::wallpaper_toggle;
use crate::components::weather::WeatherComponent;
use crate::layout::model::LayoutNode;
use crate::layout::types::WidgetFeatureToggle;
use crate::menu_state::MenuStore;
use crate::ui::feature_toggles::simple_toggle::SimpleToggle;
use crate::ui::main_window::trigger_window_resize;
use waft_client::{EntityActionCallback, EntityStore};
use waft_ui_gtk::widgets::feature_grid::{FeatureGridItem, FeatureGridWidget};

/// Shared context for the layout renderer, providing access to entity store,
/// action routing, and component lifetime management.
pub struct RenderContext {
    pub store: Rc<EntityStore>,
    pub action_callback: EntityActionCallback,
    pub calendar_selection: Rc<CalendarSelectionStore>,
    /// Keeps components alive (entity subscriptions, toggle state).
    keep_alive: RefCell<Vec<Box<dyn std::any::Any>>>,
    /// Pre-created tab buttons for the right column stack. Created eagerly so
    /// they can be placed in the header before the RightColumnStack is rendered.
    controls_tab_btn: gtk::ToggleButton,
    exit_tab_btn: gtk::ToggleButton,
}

impl RenderContext {
    pub fn new(
        store: Rc<EntityStore>,
        action_callback: EntityActionCallback,
        calendar_selection: Rc<CalendarSelectionStore>,
    ) -> Self {
        let controls_icon = IconWidget::from_name("emblem-system-symbolic", 16);
        let controls_tab_btn = gtk::ToggleButton::builder()
            .child(controls_icon.widget())
            .css_classes(["tab-pill", "flat"])
            .tooltip_text(crate::i18n::t("tab-controls"))
            .active(true)
            .build();

        let exit_icon = IconWidget::from_name("system-shutdown-symbolic", 16);
        let exit_tab_btn = gtk::ToggleButton::builder()
            .child(exit_icon.widget())
            .css_classes(["tab-pill", "flat"])
            .tooltip_text(crate::i18n::t("tab-exit"))
            .build();

        exit_tab_btn.set_group(Some(&controls_tab_btn));

        Self {
            store,
            action_callback,
            calendar_selection,
            keep_alive: RefCell::new(Vec::new()),
            controls_tab_btn,
            exit_tab_btn,
        }
    }
}

/// Render a LayoutNode tree into a GTK widget tree (full tree, no splitting).
#[allow(dead_code)]
pub fn render_layout(
    tree: &LayoutNode,
    ctx: &Rc<RenderContext>,
    menu_store: &Rc<MenuStore>,
) -> gtk::Widget {
    render_node(tree, ctx, menu_store)
}

/// Render only the Header and Divider children of an Overview node into a vertical box.
pub fn render_header_area(
    tree: &LayoutNode,
    ctx: &Rc<RenderContext>,
    menu_store: &Rc<MenuStore>,
) -> gtk::Box {
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 12);
    if let LayoutNode::Overview { children } = tree {
        for child in children {
            match child {
                LayoutNode::Header { .. } | LayoutNode::Divider => {
                    let widget = render_node(child, ctx, menu_store);
                    vbox.append(&widget);
                }
                _ => {}
            }
        }
    }
    vbox
}

/// Render only the non-Header, non-Divider children of an Overview node into a vertical box.
pub fn render_body_area(
    tree: &LayoutNode,
    ctx: &Rc<RenderContext>,
    menu_store: &Rc<MenuStore>,
) -> gtk::Box {
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 12);
    if let LayoutNode::Overview { children } = tree {
        for child in children {
            match child {
                LayoutNode::Header { .. } | LayoutNode::Divider => {}
                _ => {
                    let widget = render_node(child, ctx, menu_store);
                    vbox.append(&widget);
                }
            }
        }
    }
    vbox
}

fn render_layout_box(
    orientation: gtk::Orientation,
    halign: &Option<String>,
    children: &[LayoutNode],
    ctx: &Rc<RenderContext>,
    menu_store: &Rc<MenuStore>,
) -> gtk::Widget {
    let container = gtk::Box::new(orientation, 12);

    if let Some(align_str) = halign {
        let align = match align_str.as_str() {
            "start" => gtk::Align::Start,
            "end" => gtk::Align::End,
            "center" => gtk::Align::Center,
            "fill" => gtk::Align::Fill,
            _ => gtk::Align::Fill,
        };
        container.set_halign(align);

        // When halign is "end", also set hexpand so it pushes to the right
        if align_str == "end" {
            container.set_hexpand(true);
            container.set_valign(gtk::Align::Start);
        }
    }

    for child in children {
        let widget = render_node(child, ctx, menu_store);
        container.append(&widget);
    }
    container.upcast()
}

fn render_node(
    node: &LayoutNode,
    ctx: &Rc<RenderContext>,
    menu_store: &Rc<MenuStore>,
) -> gtk::Widget {
    match node {
        LayoutNode::Overview { children } => {
            let vbox = gtk::Box::new(gtk::Orientation::Vertical, 12);
            for child in children {
                let widget = render_node(child, ctx, menu_store);
                vbox.append(&widget);
            }
            vbox.upcast()
        }

        LayoutNode::Header { children } => {
            let hbox = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(16)
                .hexpand(true)
                .build();
            for child in children {
                let widget = render_node(child, ctx, menu_store);
                hbox.append(&widget);
            }
            hbox.upcast()
        }

        LayoutNode::TwoColumns { children } => {
            let hbox = gtk::Box::new(gtk::Orientation::Horizontal, 24);
            hbox.set_hexpand(true);

            let mut col_iter = children.iter();

            // First column
            if let Some(child) = col_iter.next() {
                let widget = render_node(child, ctx, menu_store);
                if let Some(w) = widget.downcast_ref::<gtk::Box>() {
                    w.set_hexpand(true);
                    w.set_width_request(480);
                }
                hbox.append(&widget);
            }

            // Spacer between columns
            let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
            spacer.set_hexpand(true);
            hbox.append(&spacer);

            // Second column
            if let Some(child) = col_iter.next() {
                let widget = render_node(child, ctx, menu_store);
                if let Some(w) = widget.downcast_ref::<gtk::Box>() {
                    w.set_hexpand(true);
                    w.set_width_request(480);
                }
                hbox.append(&widget);
            }

            hbox.upcast()
        }

        LayoutNode::Box { halign, children } => render_layout_box(
            gtk::Orientation::Vertical,
            halign,
            children,
            ctx,
            menu_store,
        ),

        LayoutNode::Row { halign, children } => render_layout_box(
            gtk::Orientation::Horizontal,
            halign,
            children,
            ctx,
            menu_store,
        ),

        LayoutNode::Col { halign, children } => render_layout_box(
            gtk::Orientation::Vertical,
            halign,
            children,
            ctx,
            menu_store,
        ),

        LayoutNode::Divider => {
            let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
            sep.set_hexpand(true);
            sep.upcast()
        }

        LayoutNode::Component { name } => render_component(name, ctx, menu_store),

        LayoutNode::FeatureToggleGrid { children } => {
            render_feature_toggle_grid(children, ctx, menu_store)
        }

        LayoutNode::RightColumnStack { controls, exit } => {
            let controls_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
            for child in controls {
                let widget = render_node(child, ctx, menu_store);
                controls_box.append(&widget);
            }

            let exit_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
            for child in exit {
                let widget = render_node(child, ctx, menu_store);
                exit_box.append(&widget);
            }

            let component = RightColumnStackComponent::new(
                &controls_box.upcast(),
                &exit_box.upcast(),
                &ctx.controls_tab_btn,
                &ctx.exit_tab_btn,
            );
            let widget = component.widget();
            ctx.keep_alive.borrow_mut().push(Box::new(component));
            widget
        }

        LayoutNode::ControlsTabButton => ctx.controls_tab_btn.clone().upcast(),

        LayoutNode::ExitTabButton => ctx.exit_tab_btn.clone().upcast(),

        // Legacy Widget and Unmatched nodes are no longer supported
        LayoutNode::Widget { id } => {
            warn!("[renderer] Legacy <Widget id=\"{id}\"> elements are no longer supported");
            gtk::Box::new(gtk::Orientation::Vertical, 0).upcast()
        }

        LayoutNode::Unmatched => {
            // Legacy unmatched catch-all no longer functional
            gtk::Box::new(gtk::Orientation::Vertical, 0).upcast()
        }
    }
}

/// Create a purpose-built entity component by name.
fn render_component(
    name: &str,
    ctx: &Rc<RenderContext>,
    menu_store: &Rc<MenuStore>,
) -> gtk::Widget {
    let mut keep = ctx.keep_alive.borrow_mut();
    match name {
        "Clock" => {
            let c = ClockComponent::new(&ctx.store);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "CurrentProject" => {
            let c = crate::components::current_project::CurrentProjectComponent::new(&ctx.store);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "Battery" => {
            let c = BatteryComponent::new(&ctx.store);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "Weather" => {
            let c = WeatherComponent::new(&ctx.store);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "ProviderUsage" => {
            let c = ProvidersComponent::new(&ctx.store);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "WorkHours" => {
            let c = WorkHoursComponent::new(&ctx.store);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "KeyboardLayout" => {
            let c = KeyboardLayoutComponent::new(&ctx.store, &ctx.action_callback);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "SettingsButton" => {
            let c = SettingsButtonComponent::new(&ctx.store, &ctx.action_callback);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "SessionActions" => {
            let c = SessionActionsComponent::new(&ctx.action_callback);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "SystemActions" => {
            let c = SystemActionsComponent::new(&ctx.action_callback);
            let w = c.widget();
            keep.push(Box::new(c));
            w
        }
        "Calendar" => {
            let c = CalendarComponent::new(&ctx.store, &ctx.calendar_selection);
            let w = c.widget().clone();
            keep.push(Box::new(c));
            w
        }
        "Agenda" => {
            let c = AgendaComponent::new(&ctx.store, menu_store, &ctx.calendar_selection, true);
            let w = c.widget().clone();
            keep.push(Box::new(c));
            w
        }
        "Events" => {
            let c = EventsComponent::new(&ctx.store, menu_store, &ctx.calendar_selection);
            let w = c.widget().clone();
            keep.push(Box::new(c));
            w
        }
        "NotificationList" => {
            let c = NotificationsComponent::new(&ctx.store, &ctx.action_callback, menu_store);
            let w = c.widget().clone();
            keep.push(Box::new(c));
            w
        }
        "AudioSliders" => {
            let c = AudioSlidersComponent::new(&ctx.store, &ctx.action_callback, menu_store);
            let w = c.widget().clone();
            keep.push(Box::new(c));
            w
        }
        "BrightnessSliders" => {
            let c = BrightnessSlidersComponent::new(&ctx.store, &ctx.action_callback);
            let w = c.widget().clone();
            keep.push(Box::new(c));
            w
        }
        _ => {
            warn!("[renderer] Unknown component: {name}");
            gtk::Box::new(gtk::Orientation::Vertical, 0).upcast()
        }
    }
}

/// Render a FeatureToggleGrid with Component children.
fn render_feature_toggle_grid(
    children: &[LayoutNode],
    ctx: &Rc<RenderContext>,
    menu_store: &Rc<MenuStore>,
) -> gtk::Widget {
    // Create toggle components and wire into a grid
    let resize_cb: Rc<dyn Fn()> = Rc::new(trigger_window_resize);
    let grid = Rc::new(FeatureGridWidget::new(
        &[],
        menu_store.clone(),
        Some(resize_cb),
    ));

    // Two-phase init for dynamic toggle rebuild cycle
    let rebuild_slot: RebuildSlot = Rc::new(RefCell::new(None));

    let slot_for_dynamic = rebuild_slot.clone();
    let dynamic_rebuild: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(ref rebuild) = *slot_for_dynamic.borrow() {
            rebuild();
        }
    });

    let mut dynamic_sources: Vec<Rc<dyn DynamicToggleSource>> = Vec::new();

    {
        let mut keep = ctx.keep_alive.borrow_mut();

        for child in children {
            match child {
                LayoutNode::Component { name } => match name.as_str() {
                    "DndToggle" => {
                        let t = Rc::new(dnd_toggle(
                            &ctx.store,
                            &ctx.action_callback,
                            dynamic_rebuild.clone(),
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "CaffeineToggle" => {
                        let t = Rc::new(caffeine_toggle(
                            &ctx.store,
                            &ctx.action_callback,
                            dynamic_rebuild.clone(),
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "ActivityToggle" => {
                        let t = Rc::new(activity_toggle(
                            &ctx.store,
                            &ctx.action_callback,
                            dynamic_rebuild.clone(),
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "DarkModeToggle" => {
                        let t = Rc::new(dark_mode_toggle(
                            &ctx.store,
                            &ctx.action_callback,
                            dynamic_rebuild.clone(),
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "NightLightToggle" => {
                        let t = Rc::new(night_light_toggle(
                            &ctx.store,
                            &ctx.action_callback,
                            dynamic_rebuild.clone(),
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "PowerProfilesToggle" => {
                        let t = Rc::new(PowerProfilesToggle::new(
                            &ctx.store,
                            &ctx.action_callback,
                            menu_store,
                            &dynamic_rebuild,
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "WallpaperToggle" => {
                        let t = Rc::new(wallpaper_toggle(
                            &ctx.store,
                            &ctx.action_callback,
                            dynamic_rebuild.clone(),
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "BluetoothToggles" => {
                        let bt = Rc::new(BluetoothToggles::new(
                            &ctx.store,
                            &ctx.action_callback,
                            menu_store,
                            &dynamic_rebuild,
                        ));
                        dynamic_sources.push(bt.clone());
                        keep.push(Box::new(bt));
                    }
                    "WifiToggles" => {
                        let t = Rc::new(WifiToggles::new(
                            &ctx.store,
                            &ctx.action_callback,
                            menu_store,
                            &dynamic_rebuild,
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "WiredToggles" => {
                        let t = Rc::new(WiredToggles::new(
                            &ctx.store,
                            &ctx.action_callback,
                            menu_store,
                            &dynamic_rebuild,
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "VpnToggles" => {
                        let t = Rc::new(VpnToggles::new(
                            &ctx.store,
                            &ctx.action_callback,
                            menu_store,
                            &dynamic_rebuild,
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "TetheringToggles" => {
                        let t = Rc::new(TetheringToggles::new(
                            &ctx.store,
                            &ctx.action_callback,
                            menu_store,
                            &dynamic_rebuild,
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "AirplaneToggle" => {
                        let t = Rc::new(airplane_toggle(
                            &ctx.store,
                            &ctx.action_callback,
                            dynamic_rebuild.clone(),
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    "BackupToggle" => {
                        let t = Rc::new(BackupToggle::new(
                            &ctx.store,
                            &ctx.action_callback,
                            menu_store,
                            dynamic_rebuild.clone(),
                        ));
                        dynamic_sources.push(t.clone());
                        keep.push(Box::new(t));
                    }
                    _ => warn!("[renderer] Unknown toggle component in FeatureToggleGrid: {name}"),
                },
                LayoutNode::Widget { id } => {
                    debug!("[renderer] FeatureToggleGrid legacy Widget child: {id}");
                    // Legacy Widget children in a mixed grid are not supported.
                    // They should use a separate FeatureToggleGrid with only Widget children.
                    warn!(
                        "[renderer] <Widget> inside component-based FeatureToggleGrid is not supported: {id}"
                    );
                }
                _ => {}
            }
        }
    }

    // Wire the real rebuild closure
    let grid_ref = grid.clone();
    let rebuild: Rc<dyn Fn()> = Rc::new(move || {
        let mut all: Vec<Rc<WidgetFeatureToggle>> = Vec::new();
        for source in &dynamic_sources {
            all.extend(source.as_feature_toggles());
        }
        all.sort_by_key(|t| t.weight);
        let grid_items: Vec<FeatureGridItem> = all
            .iter()
            .map(|t| FeatureGridItem {
                id: t.id.clone(),
                toggle: t.toggle.clone(),
                menu: t.menu.clone(),
            })
            .collect();
        grid_ref.sync_toggles(&grid_items);
    });

    *rebuild_slot.borrow_mut() = Some(rebuild.clone());

    // Initial sync
    rebuild();

    grid.widget().clone().upcast()
}

/// Trait for dynamic toggle sources that produce a variable number of feature toggles.
trait DynamicToggleSource {
    fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>>;
}

impl DynamicToggleSource for BluetoothToggles {
    fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>> {
        BluetoothToggles::as_feature_toggles(self)
    }
}

impl DynamicToggleSource for WifiToggles {
    fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>> {
        WifiToggles::as_feature_toggles(self)
    }
}

impl DynamicToggleSource for WiredToggles {
    fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>> {
        WiredToggles::as_feature_toggles(self)
    }
}

impl DynamicToggleSource for VpnToggles {
    fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>> {
        VpnToggles::as_feature_toggles(self)
    }
}

impl DynamicToggleSource for TetheringToggles {
    fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>> {
        TetheringToggles::as_feature_toggles(self)
    }
}

impl DynamicToggleSource for SimpleToggle {
    fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>> {
        SimpleToggle::as_feature_toggles(self)
    }
}

impl DynamicToggleSource for BackupToggle {
    fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>> {
        BackupToggle::as_feature_toggles(self)
    }
}

impl DynamicToggleSource for PowerProfilesToggle {
    fn as_feature_toggles(&self) -> Vec<Rc<WidgetFeatureToggle>> {
        PowerProfilesToggle::as_feature_toggles(self)
    }
}
