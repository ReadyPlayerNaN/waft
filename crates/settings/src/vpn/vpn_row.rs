//! VPN connection profile row: connect/disconnect action plus delete button.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use waft_ui_gtk::icons::IconWidget;

use crate::i18n::t;

/// Props for creating or updating a VPN row.
#[derive(Clone)]
pub struct VpnRowProps {
    pub name: String,
    pub connected: bool,
    /// Navigate callback (opens the profile detail sub-page). `None` makes
    /// the row non-activatable.
    pub on_navigate: Option<Rc<dyn Fn()>>,
}

/// Output events from a VPN row.
pub enum VpnRowOutput {
    Activate,
    Deactivate,
    Remove,
}

type OutputCallback = Rc<RefCell<Option<Box<dyn Fn(VpnRowOutput)>>>>;
type NavigateCallback = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// A VPN connection row with XML-defined structure (action + delete buttons).
pub struct VpnRow {
    pub root: adw::ActionRow,
    action_button: gtk::Button,
    active_icon_slot: gtk::Box,
    _active_icon: IconWidget,
    connected: Rc<Cell<bool>>,
    navigate_cb: NavigateCallback,
    output_cb: OutputCallback,
}

impl VpnRow {
    pub fn build(props: &VpnRowProps) -> Self {
        let builder = gtk::Builder::from_resource("/com/waft/settings/vpn-row.ui");
        let root: adw::ActionRow = builder
            .object("root")
            .expect("vpn-row.ui must contain root");
        let action_button: gtk::Button = builder
            .object("action_button")
            .expect("vpn-row.ui must contain action_button");
        let active_icon_slot: gtk::Box = builder
            .object("active_icon_slot")
            .expect("vpn-row.ui must contain active_icon_slot");
        let delete_button: gtk::Button = builder
            .object("delete_button")
            .expect("vpn-row.ui must contain delete_button");
        let active_icon = IconWidget::from_name("emblem-default-symbolic", 16);
        active_icon_slot.append(active_icon.widget());
        let connected = Rc::new(Cell::new(false));
        let navigate_cb: NavigateCallback = Rc::new(RefCell::new(None));
        let output_cb: OutputCallback = Rc::new(RefCell::new(None));
        {
            let navigate_cb = navigate_cb.clone();
            root.connect_activated(move |_| {
                if let Some(callback) = navigate_cb.borrow().as_ref() {
                    callback();
                }
            });
        }
        {
            let output_cb = output_cb.clone();
            let connected = connected.clone();
            action_button.connect_clicked(move |_| {
                let output = if connected.get() {
                    VpnRowOutput::Deactivate
                } else {
                    VpnRowOutput::Activate
                };
                if let Some(callback) = output_cb.borrow().as_ref() {
                    callback(output);
                }
            });
        }
        {
            let output_cb = output_cb.clone();
            delete_button.connect_clicked(move |_| {
                if let Some(callback) = output_cb.borrow().as_ref() {
                    callback(VpnRowOutput::Remove);
                }
            });
        }
        let row = Self {
            root,
            action_button,
            active_icon_slot,
            _active_icon: active_icon,
            connected,
            navigate_cb,
            output_cb,
        };
        row.update(props);
        row
    }

    pub fn update(&self, props: &VpnRowProps) {
        self.root.set_title(&props.name);
        let label = if props.connected {
            t("wired-disconnect")
        } else {
            t("wired-connect")
        };
        self.action_button.set_label(&label);
        self.active_icon_slot.set_visible(props.connected);
        self.connected.set(props.connected);
        *self.navigate_cb.borrow_mut() = props.on_navigate.clone();
        self.root.set_activatable(props.on_navigate.is_some());
    }

    /// Update only the state subtitle without touching title/buttons.
    pub fn set_subtitle(&self, subtitle: &str) {
        self.root.set_subtitle(subtitle);
    }

    pub fn connect_output<F: Fn(VpnRowOutput) + 'static>(&self, callback: F) {
        *self.output_cb.borrow_mut() = Some(Box::new(callback));
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
}
