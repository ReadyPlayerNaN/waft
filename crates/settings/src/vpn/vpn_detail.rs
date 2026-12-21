//! Detail sub-page for a single VPN connection profile.
//!
//! Shows autoconnect for every VPN type and WireGuard profile settings
//! (address, DNS, MTU, peer endpoint/allowed-IPs/keepalive) for wireguard
//! profiles. Autoconnect applies immediately; WireGuard fields apply via the
//! Apply button (single `update-settings` action). Pushed onto the
//! NavigationView from the VPN list.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use waft_protocol::entity::network::{Vpn, VpnType};

use crate::i18n::t;

type OutputCallback = Rc<RefCell<Option<Box<dyn Fn(VpnDetailOutput)>>>>;

/// Props for the VPN detail page.
#[derive(Clone, PartialEq)]
pub struct VpnDetailProps {
    pub name: String,
    pub vpn_type: VpnType,
    pub netbird: Option<waft_protocol::entity::network::NetBirdVpn>,
    pub state: waft_protocol::entity::network::VpnState,
    pub autoconnect: Option<bool>,
    pub wg_address: Option<String>,
    pub wg_dns: Option<String>,
    pub wg_mtu: Option<u32>,
    pub wg_endpoint: Option<String>,
    pub wg_allowed_ips: Option<String>,
    pub wg_keepalive: Option<u32>,
}

impl From<&Vpn> for VpnDetailProps {
    fn from(vpn: &Vpn) -> Self {
        Self {
            name: vpn.name.clone(),
            vpn_type: vpn.vpn_type,
            netbird: vpn.netbird.clone(),
            state: vpn.state,
            autoconnect: vpn.autoconnect,
            wg_address: vpn.wg_address.clone(),
            wg_dns: vpn.wg_dns.clone(),
            wg_mtu: vpn.wg_mtu,
            wg_endpoint: vpn.wg_endpoint.clone(),
            wg_allowed_ips: vpn.wg_allowed_ips.clone(),
            wg_keepalive: vpn.wg_keepalive,
        }
    }
}

/// Output events from the VPN detail page.
#[derive(Debug, Clone)]
pub enum VpnDetailOutput {
    UpdateSettings { settings: serde_json::Value },
    Remove { current_name: String },
    Switch,
    CancelSignIn,
}

/// Stateful detail page for a single VPN profile.
pub struct VpnDetailPage {
    pub root: gtk::Box,
    autoconnect_row: adw::SwitchRow,
    autoconnect_handler: glib::SignalHandlerId,
    wg_group: adw::PreferencesGroup,
    address_entry: adw::EntryRow,
    dns_entry: adw::EntryRow,
    endpoint_entry: adw::EntryRow,
    allowed_ips_entry: adw::EntryRow,
    keepalive_row: adw::SpinRow,
    mtu_row: adw::SpinRow,
    delete_button: gtk::Button,
    netbird_group: adw::PreferencesGroup,
    netbird_name: adw::EntryRow,
    netbird_url: adw::EntryRow,
    netbird_switch: gtk::Button,
    netbird_cancel: gtk::Button,
    netbird_values: Rc<RefCell<(String, Option<String>)>>,
    output_cb: OutputCallback,
}

const KEEPALIVE_MAX: f64 = 3600.0;
const MTU_MAX: f64 = 9000.0;

impl VpnDetailPage {
    pub fn new(props: &VpnDetailProps) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();

        // -- General: autoconnect applies to every VPN technology --
        let general_group = adw::PreferencesGroup::builder()
            .title(t("vpn-detail-general"))
            .build();
        let autoconnect_row = adw::SwitchRow::builder()
            .title(t("vpn-autoconnect"))
            .build();
        general_group.add(&autoconnect_row);
        root.append(&general_group);

        // -- WireGuard profile settings --
        let wg_group = adw::PreferencesGroup::builder()
            .title(t("vpn-detail-wireguard"))
            .description(t("vpn-detail-wireguard-hint"))
            .build();

        let address_entry = adw::EntryRow::builder()
            .title(t("vpn-address"))
            .tooltip_text(t("vpn-address-hint"))
            .build();
        wg_group.add(&address_entry);

        let dns_entry = adw::EntryRow::builder()
            .title(t("vpn-dns"))
            .tooltip_text(t("vpn-dns-hint"))
            .build();
        wg_group.add(&dns_entry);

        let endpoint_entry = adw::EntryRow::builder()
            .title(t("vpn-endpoint"))
            .tooltip_text(t("vpn-endpoint-hint"))
            .build();
        wg_group.add(&endpoint_entry);

        let allowed_ips_entry = adw::EntryRow::builder()
            .title(t("vpn-allowed-ips"))
            .tooltip_text(t("vpn-allowed-ips-hint"))
            .build();
        wg_group.add(&allowed_ips_entry);

        let keepalive_row = adw::SpinRow::with_range(0.0, KEEPALIVE_MAX, 5.0);
        keepalive_row.set_title(&t("vpn-keepalive"));
        wg_group.add(&keepalive_row);

        let mtu_row = adw::SpinRow::with_range(0.0, MTU_MAX, 10.0);
        mtu_row.set_title(&t("vpn-mtu"));
        wg_group.add(&mtu_row);

        let apply_button = gtk::Button::builder()
            .label(t("vpn-apply"))
            .css_classes(["suggested-action"])
            .halign(gtk::Align::End)
            .build();
        wg_group.add(&apply_button);
        root.append(&wg_group);

        let netbird_group = adw::PreferencesGroup::builder().title("NetBird").build();
        let netbird_name = adw::EntryRow::builder()
            .title(t("vpn-netbird-name"))
            .build();
        let netbird_url = adw::EntryRow::builder().title(t("vpn-netbird-url")).build();
        let netbird_apply = gtk::Button::with_label(&t("vpn-apply"));
        let netbird_switch = gtk::Button::with_label(&t("vpn-netbird-switch"));
        let netbird_cancel = gtk::Button::with_label(&t("vpn-netbird-cancel"));
        netbird_group.add(&netbird_name);
        netbird_group.add(&netbird_url);
        netbird_group.add(&netbird_apply);
        netbird_group.add(&netbird_switch);
        netbird_group.add(&netbird_cancel);
        root.append(&netbird_group);
        let netbird_values = Rc::new(RefCell::new((String::new(), None)));

        // -- Danger zone: delete profile (destructive) --
        let danger_group = adw::PreferencesGroup::builder().build();
        let delete_button = gtk::Button::builder()
            .label(t("vpn-detail-remove"))
            .css_classes(["destructive-action"])
            .build();
        danger_group.add(&delete_button);
        root.append(&danger_group);

        let output_cb: OutputCallback = Rc::new(RefCell::new(None));

        {
            let cb_ref = output_cb.clone();
            let applied = netbird_values.clone();
            delete_button.connect_clicked(move |_| {
                if let Some(ref cb) = *cb_ref.borrow() {
                    let current_name = applied.borrow().0.clone();
                    cb(VpnDetailOutput::Remove { current_name });
                }
            });
        }

        {
            let cb = output_cb.clone();
            let applied = netbird_values.clone();
            let name = netbird_name.clone();
            let url = netbird_url.clone();
            netbird_apply.connect_clicked(move |_| {
                let current = applied.borrow();
                let mut settings = serde_json::Map::new();
                if name.is_sensitive() && name.text().as_str() != current.0 {
                    settings.insert("name".into(), serde_json::json!(name.text().as_str()));
                }
                if url.is_sensitive() && Some(url.text().as_str()) != current.1.as_deref() {
                    settings.insert(
                        "management_url".into(),
                        serde_json::json!(url.text().as_str()),
                    );
                }
                if !settings.is_empty()
                    && let Some(cb) = cb.borrow().as_ref()
                {
                    cb(VpnDetailOutput::UpdateSettings {
                        settings: settings.into(),
                    });
                }
            });
        }
        {
            let cb = output_cb.clone();
            netbird_switch.connect_clicked(move |_| {
                if let Some(cb) = cb.borrow().as_ref() {
                    cb(VpnDetailOutput::Switch);
                }
            });
            let cb = output_cb.clone();
            netbird_cancel.connect_clicked(move |_| {
                if let Some(cb) = cb.borrow().as_ref() {
                    cb(VpnDetailOutput::CancelSignIn);
                }
            });
        }

        let cb_ref = output_cb.clone();
        let autoconnect_handler = autoconnect_row.connect_active_notify(move |row| {
            if let Some(ref cb) = *cb_ref.borrow() {
                cb(VpnDetailOutput::UpdateSettings {
                    settings: serde_json::json!({ "autoconnect": row.is_active() }),
                });
            }
        });

        {
            let cb_ref = output_cb.clone();
            let address = address_entry.clone();
            let dns = dns_entry.clone();
            let endpoint = endpoint_entry.clone();
            let allowed = allowed_ips_entry.clone();
            let keepalive = keepalive_row.clone();
            let mtu = mtu_row.clone();
            apply_button.connect_clicked(move |_| {
                if let Some(ref cb) = *cb_ref.borrow() {
                    cb(VpnDetailOutput::UpdateSettings {
                        settings: serde_json::json!({
                            "address": address.text().to_string(),
                            "dns": dns.text().to_string(),
                            "endpoint": endpoint.text().to_string(),
                            "allowed_ips": allowed.text().to_string(),
                            "keepalive": keepalive.value() as u32,
                            "mtu": mtu.value() as u32,
                        }),
                    });
                }
            });
        }

        let page = Self {
            root,
            autoconnect_row,
            autoconnect_handler,
            wg_group,
            address_entry,
            dns_entry,
            endpoint_entry,
            allowed_ips_entry,
            keepalive_row,
            mtu_row,
            delete_button,
            netbird_group,
            netbird_name,
            netbird_url,
            netbird_switch,
            netbird_cancel,
            netbird_values,
            output_cb,
        };
        page.update(props);
        page
    }

    pub fn update(&self, props: &VpnDetailProps) {
        self.autoconnect_row.set_visible(props.netbird.is_none());
        self.netbird_group.set_visible(props.netbird.is_some());
        self.delete_button.set_sensitive(
            props
                .netbird
                .as_ref()
                .is_none_or(|netbird| netbird.profile_mutable),
        );
        if let Some(netbird) = &props.netbird {
            let mut applied = self.netbird_values.borrow_mut();
            if applied.0 != props.name {
                self.netbird_name.set_text(&props.name);
            }
            if applied.1 != netbird.management_url {
                self.netbird_url
                    .set_text(netbird.management_url.as_deref().unwrap_or(""));
            }
            *applied = (props.name.clone(), netbird.management_url.clone());
            let disconnected =
                props.state == waft_protocol::entity::network::VpnState::Disconnected;
            self.netbird_name.set_sensitive(netbird.profile_mutable);
            self.netbird_url
                .set_sensitive(disconnected && netbird.settings_editable);
            self.netbird_switch
                .set_sensitive(disconnected && netbird.unavailable_reason.is_none());
            self.netbird_cancel.set_visible(netbird.sign_in_pending);
        }
        // Block the autoconnect handler while restocking the switch.
        self.autoconnect_row.block_signal(&self.autoconnect_handler);
        self.autoconnect_row
            .set_active(props.autoconnect.unwrap_or(true));
        self.autoconnect_row
            .unblock_signal(&self.autoconnect_handler);

        let is_wireguard = props.vpn_type == VpnType::Wireguard;
        self.wg_group.set_visible(is_wireguard);
        if !is_wireguard {
            return;
        }

        self.address_entry
            .set_text(props.wg_address.as_deref().unwrap_or(""));
        self.dns_entry
            .set_text(props.wg_dns.as_deref().unwrap_or(""));
        self.endpoint_entry
            .set_text(props.wg_endpoint.as_deref().unwrap_or(""));
        self.allowed_ips_entry
            .set_text(props.wg_allowed_ips.as_deref().unwrap_or(""));
        self.keepalive_row
            .set_value(f64::from(props.wg_keepalive.unwrap_or(0)));
        self.mtu_row.set_value(f64::from(props.wg_mtu.unwrap_or(0)));
    }

    pub fn connect_output<F: Fn(VpnDetailOutput) + 'static>(&self, callback: F) {
        *self.output_cb.borrow_mut() = Some(Box::new(callback));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use waft_protocol::entity::network::{NetBirdVpn, VpnState};

    #[test]
    #[ignore = "requires a GTK display; run this test alone"]
    fn gtk_netbird_detail_reconciles_backend_controls() {
        gtk::init().expect("GTK display");
        adw::init().expect("Adwaita");
        let mut props = VpnDetailProps {
            name: "NetBird test profile".into(),
            vpn_type: VpnType::Vpn,
            netbird: Some(NetBirdVpn {
                management_url: Some("https://management.example.test".into()),
                settings_editable: true,
                profile_mutable: true,
                sign_in_pending: false,
                unavailable_reason: None,
            }),
            state: VpnState::Disconnected,
            autoconnect: None,
            wg_address: None,
            wg_dns: None,
            wg_mtu: None,
            wg_endpoint: None,
            wg_allowed_ips: None,
            wg_keepalive: None,
        };
        let page = VpnDetailPage::new(&props);
        assert!(page.netbird_group.is_visible());
        assert!(!page.autoconnect_row.is_visible());
        assert!(!page.wg_group.is_visible());
        assert_eq!(page.netbird_name.text().as_str(), props.name);
        assert_eq!(
            page.netbird_url.text().as_str(),
            "https://management.example.test"
        );
        assert!(page.netbird_switch.is_sensitive());
        let outputs = Rc::new(RefCell::new(Vec::new()));
        page.connect_output({
            let outputs = outputs.clone();
            move |output| outputs.borrow_mut().push(output)
        });
        page.netbird_switch.emit_clicked();
        props.state = VpnState::Connecting;
        page.update(&props);
        assert!(!page.netbird_url.is_sensitive());
        assert!(!page.netbird_switch.is_sensitive());
        assert!(
            !page.netbird_cancel.is_visible(),
            "external transitions cannot be cancelled"
        );
        props.netbird.as_mut().expect("gtk netbird detail reconciles backend controls").sign_in_pending = true;
        page.update(&props);
        assert!(page.netbird_cancel.is_visible());
        page.netbird_cancel.emit_clicked();
        assert!(matches!(
            outputs.borrow().as_slice(),
            [VpnDetailOutput::Switch, VpnDetailOutput::CancelSignIn]
        ));
        props.state = VpnState::Disconnected;
        props.name = "Renamed NetBird test profile".into();
        props.netbird.as_mut().expect("gtk netbird detail reconciles backend controls").sign_in_pending = false;
        page.update(&props);
        assert_eq!(page.netbird_name.text().as_str(), props.name);
        page.delete_button.emit_clicked();
        assert!(
            matches!(outputs.borrow().last(), Some(VpnDetailOutput::Remove { current_name }) if current_name == &props.name)
        );
        props.netbird.as_mut().expect("gtk netbird detail reconciles backend controls").profile_mutable = false;
        page.update(&props);
        assert!(!page.netbird_name.is_sensitive());
        assert!(!page.delete_button.is_sensitive());
        props.netbird = None;
        props.vpn_type = VpnType::Wireguard;
        page.update(&props);
        assert!(!page.netbird_group.is_visible());
        assert!(page.wg_group.is_visible());
        assert!(page.autoconnect_row.is_visible());
        assert!(page.delete_button.is_sensitive());
    }
}
