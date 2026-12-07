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
    Remove,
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
    _delete_button: gtk::Button,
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
        let autoconnect_row = adw::SwitchRow::builder().title(t("vpn-autoconnect")).build();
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
            delete_button.connect_clicked(move |_| {
                if let Some(ref cb) = *cb_ref.borrow() {
                    cb(VpnDetailOutput::Remove);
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
            _delete_button: delete_button,
            output_cb,
        };
        page.update(props);
        page
    }

    pub fn update(&self, props: &VpnDetailProps) {
        // Block the autoconnect handler while restocking the switch.
        self.autoconnect_row.block_signal(&self.autoconnect_handler);
        self.autoconnect_row.set_active(props.autoconnect.unwrap_or(true));
        self.autoconnect_row.unblock_signal(&self.autoconnect_handler);

        let is_wireguard = props.vpn_type == VpnType::Wireguard;
        self.wg_group.set_visible(is_wireguard);
        if !is_wireguard {
            return;
        }

        self.address_entry.set_text(props.wg_address.as_deref().unwrap_or(""));
        self.dns_entry.set_text(props.wg_dns.as_deref().unwrap_or(""));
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
