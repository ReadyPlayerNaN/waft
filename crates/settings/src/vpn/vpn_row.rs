//! VPN connection profile row: connect/disconnect action button.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use waft_protocol::entity::network::VpnState;
use waft_ui_gtk::icons::IconWidget;

use crate::i18n::t;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum VpnEngine {
    NetBird,
    WireGuard,
    Other,
}

impl VpnEngine {
    fn icon(self) -> &'static str {
        match self {
            Self::NetBird => "waft-netbird-symbolic",
            Self::WireGuard => "waft-wireguard-symbolic",
            Self::Other => "network-vpn-symbolic",
        }
    }
}

/// Props for creating or updating a VPN row.
#[derive(Clone)]
pub struct VpnRowProps {
    pub name: String,
    pub(crate) engine: VpnEngine,
    pub state: VpnState,
    pub sign_in_pending: bool,
    /// Navigate callback (opens the profile detail sub-page). `None` makes
    /// the row non-activatable.
    pub on_navigate: Option<Rc<dyn Fn()>>,
}

/// Output events from a VPN row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VpnRowOutput {
    Activate,
    Deactivate,
    CancelSignIn,
}

fn row_action(state: VpnState, sign_in_pending: bool) -> (Option<VpnRowOutput>, &'static str) {
    match state {
        VpnState::Connected => (Some(VpnRowOutput::Deactivate), "wired-disconnect"),
        VpnState::Disconnected => (Some(VpnRowOutput::Activate), "wired-connect"),
        VpnState::Connecting if sign_in_pending => {
            (Some(VpnRowOutput::CancelSignIn), "vpn-netbird-cancel")
        }
        VpnState::Connecting => (None, "wired-connect"),
        VpnState::Disconnecting => (None, "wired-disconnect"),
    }
}

type OutputCallback = Rc<RefCell<Option<Box<dyn Fn(VpnRowOutput)>>>>;
type NavigateCallback = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// A VPN connection row with XML-defined structure (action + delete buttons).
pub struct VpnRow {
    pub root: adw::ActionRow,
    action_button: gtk::Button,
    engine_icon: IconWidget,
    engine: Cell<VpnEngine>,
    action: Rc<Cell<Option<VpnRowOutput>>>,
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
        let engine_icon = IconWidget::from_name(props.engine.icon(), 20);
        root.add_prefix(engine_icon.widget());
        let action = Rc::new(Cell::new(None));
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
            let action = action.clone();
            action_button.connect_clicked(move |_| {
                if let Some(output) = action.get()
                    && let Some(callback) = output_cb.borrow().as_ref()
                {
                    callback(output);
                }
            });
        }
        let row = Self {
            root,
            action_button,
            engine_icon,
            engine: Cell::new(props.engine),
            action,
            navigate_cb,
            output_cb,
        };
        row.update(props);
        row
    }

    pub fn update(&self, props: &VpnRowProps) {
        self.root.set_title(&props.name);
        if self.engine.replace(props.engine) != props.engine {
            self.engine_icon.set_icon(props.engine.icon());
        }
        let (action, label) = row_action(props.state, props.sign_in_pending);
        self.action.set(action);
        self.action_button.set_label(&t(label));
        self.action_button.set_sensitive(action.is_some());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_sign_in_can_be_canceled_but_tunnel_start_cannot() {
        assert_eq!(
            row_action(VpnState::Connecting, true).0,
            Some(VpnRowOutput::CancelSignIn)
        );
        assert_eq!(row_action(VpnState::Connecting, false).0, None);
        assert_eq!(
            row_action(VpnState::Disconnected, false).0,
            Some(VpnRowOutput::Activate)
        );
    }

    #[test]
    #[ignore = "requires a GTK display; run this test alone"]
    fn gtk_vpn_row_resolves_bundled_engine_icons() {
        gtk::init().expect("GTK display");
        adw::init().expect("Adwaita");
        crate::resources::register();
        crate::resources::register_icon_theme();
        let mut props = VpnRowProps {
            name: "VPN".into(),
            engine: VpnEngine::NetBird,
            state: VpnState::Disconnected,
            sign_in_pending: false,
            on_navigate: None,
        };
        let row = VpnRow::build(&props);
        assert_eq!(
            row.engine_icon.widget().icon_name().as_deref(),
            Some(props.engine.icon())
        );
        props.engine = VpnEngine::WireGuard;
        row.update(&props);
        assert_eq!(
            row.engine_icon.widget().icon_name().as_deref(),
            Some(props.engine.icon())
        );
    }
}
