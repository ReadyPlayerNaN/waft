//! Virtual devices section -- smart container.
//!
//! Subscribes to `audio-device` entity type, filters for `virtual_device == true`,
//! and renders per-device rows with volume sliders, mute buttons, and delete buttons.
//! Provides a single create button that opens a dialog with type selector.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use waft_client::EntityActionCallback;
use waft_protocol::Urn;
use waft_protocol::entity::audio::{AudioDevice, AudioDeviceKind};
use waft_ui_gtk::audio::icon::audio_device_icon;
use waft_ui_gtk::icons::IconWidget;

use crate::i18n::t;

fn action_name_for_create_kind(selected: u32) -> (&'static str, String) {
    match selected {
        1 => ("create-source", t("audio-create-virtual-source")),
        2 => ("create-duplex", t("audio-create-virtual-duplex")),
        _ => ("create-sink", t("audio-create-virtual-sink")),
    }
}

/// Cancel any pending debounce and schedule a new one-shot timer.
fn schedule_interaction_end(
    debounce_source: &Rc<RefCell<Option<glib::SourceId>>>,
    interacting: &Rc<RefCell<bool>>,
    pending_value: &Rc<RefCell<Option<f64>>>,
    scale: &gtk::Scale,
    handler_id: &Rc<glib::SignalHandlerId>,
    delay_ms: u64,
) {
    if let Some(source_id) = debounce_source.borrow_mut().take() {
        source_id.remove();
    }

    let interacting = interacting.clone();
    let pending_value = pending_value.clone();
    let scale = scale.clone();
    let handler_id = handler_id.clone();
    let debounce_inner = debounce_source.clone();

    let source_id =
        glib::timeout_add_local_once(std::time::Duration::from_millis(delay_ms), move || {
            *debounce_inner.borrow_mut() = None;
            *interacting.borrow_mut() = false;

            if let Some(v) = pending_value.borrow_mut().take() {
                scale.block_signal(&handler_id);
                scale.set_value(v);
                scale.unblock_signal(&handler_id);
            }
        });

    *debounce_source.borrow_mut() = Some(source_id);
}

/// Smart container for managing virtual audio devices.
#[derive(Clone)]
pub struct VirtualDevicesSection {
    pub root: gtk::Box,
    state: Rc<RefCell<VirtualDevicesSectionState>>,
}

struct VirtualDevicesSectionState {
    rows: HashMap<String, VirtualDeviceRow>,
    group: adw::PreferencesGroup,
    action_callback: EntityActionCallback,
}

struct VirtualDeviceRow {
    root: gtk::Box,
    #[allow(dead_code)]
    row: adw::ActionRow,
    slider: gtk::Scale,
    slider_handler_id: Rc<glib::SignalHandlerId>,
    interacting: Rc<RefCell<bool>>,
    pending_value: Rc<RefCell<Option<f64>>>,
    #[allow(dead_code)]
    pointer_down: Rc<RefCell<bool>>,
    #[allow(dead_code)]
    debounce_source: Rc<RefCell<Option<glib::SourceId>>>,
    mute_button: gtk::Button,
}

impl VirtualDeviceRow {
    fn set_volume(&self, v: f64) {
        if *self.interacting.borrow() {
            *self.pending_value.borrow_mut() = Some(v);
            return;
        }
        self.slider.block_signal(&self.slider_handler_id);
        self.slider.set_value(v);
        self.slider.unblock_signal(&self.slider_handler_id);
    }
}

impl VirtualDevicesSection {
    pub fn new(action_callback: &EntityActionCallback, kind: AudioDeviceKind) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();

        let group = adw::PreferencesGroup::builder()
            .title(t("audio-virtual-devices"))
            .build();

        let create_button = gtk::Button::builder()
            .label(t("audio-add-virtual-device"))
            .icon_name("list-add-symbolic")
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .build();

        group.set_header_suffix(Some(&create_button));
        group.set_description(Some(&t("audio-virtual-devices-empty-desc")));
        root.append(&group);

        let state = Rc::new(RefCell::new(VirtualDevicesSectionState {
            rows: HashMap::new(),
            group: group.clone(),
            action_callback: action_callback.clone(),
        }));

        {
            let cb = action_callback.clone();

            create_button.connect_clicked(move |btn| {
                let cb = cb.clone();
                show_create_dialog(btn.root().and_downcast_ref::<gtk::Window>(), &cb, kind);
            });
        }

        Self { root, state }
    }

    pub fn reconcile(&self, devices: &[(Urn, AudioDevice)]) {
        let virtual_devices: Vec<_> = devices.iter().filter(|(_, d)| d.virtual_device).collect();

        let mut state = self.state.borrow_mut();
        let mut seen = std::collections::HashSet::new();

        for (urn, device) in &virtual_devices {
            let urn_str = urn.as_str().to_string();
            seen.insert(urn_str.clone());

            if let Some(existing) = state.rows.get(&urn_str) {
                existing.set_volume(device.volume);

                let mute_icon = if device.muted {
                    "audio-volume-muted-symbolic"
                } else {
                    "audio-volume-high-symbolic"
                };
                let mute_label = if device.muted {
                    t("audio-card-unmute")
                } else {
                    t("audio-card-mute")
                };
                existing.mute_button.set_icon_name(mute_icon);
                existing.mute_button.set_tooltip_text(Some(&mute_label));

                let kind_label = match device.kind {
                    AudioDeviceKind::Output => t("audio-output-devices"),
                    AudioDeviceKind::Input => t("audio-input-devices"),
                };
                existing.row.set_subtitle(&kind_label);
                existing.row.set_title(&device.name);
                continue;
            }

            let row = self.build_virtual_row(urn, device, &state.action_callback);
            state.group.add(&row.root);
            state.rows.insert(urn_str, row);
        }

        let to_remove: Vec<String> = state
            .rows
            .keys()
            .filter(|k| !seen.contains(*k))
            .cloned()
            .collect();

        for key in to_remove {
            if let Some(vd_row) = state.rows.remove(&key) {
                state.group.remove(&vd_row.root);
            }
        }

        if virtual_devices.is_empty() {
            state
                .group
                .set_description(Some(&t("audio-virtual-devices-empty-desc")));
        } else {
            state.group.set_description(None);
        }
    }

    fn build_virtual_row(
        &self,
        urn: &Urn,
        device: &AudioDevice,
        action_callback: &EntityActionCallback,
    ) -> VirtualDeviceRow {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .build();

        let icon = IconWidget::from_name(audio_device_icon("virtual", device.kind), 16);
        let info_row = adw::ActionRow::builder()
            .title(&device.name)
            .activatable(false)
            .build();
        info_row.add_prefix(icon.widget());

        let kind_label = match device.kind {
            AudioDeviceKind::Output => t("audio-output-devices"),
            AudioDeviceKind::Input => t("audio-input-devices"),
        };
        info_row.set_subtitle(&kind_label);

        let delete_button = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(t("audio-remove-virtual-device"))
            .css_classes(["flat", "destructive-action"])
            .valign(gtk::Align::Center)
            .build();

        let sink_name = device
            .sink_name
            .clone()
            .unwrap_or_else(|| urn.id().to_string());

        {
            let cb = action_callback.clone();
            let device_urn = urn.clone();
            let device_kind = device.kind;
            let device_sink_name = sink_name.clone();
            delete_button.connect_clicked(move |_| {
                let (action, params) = match device_kind {
                    AudioDeviceKind::Output => (
                        "remove-sink",
                        serde_json::json!({ "sink_name": device_sink_name }),
                    ),
                    AudioDeviceKind::Input => (
                        "remove-source",
                        serde_json::json!({ "source_name": device_sink_name }),
                    ),
                };
                cb(device_urn.clone(), action.to_string(), params);
            });
        }

        let mute_icon = if device.muted {
            "audio-volume-muted-symbolic"
        } else {
            "audio-volume-high-symbolic"
        };
        let mute_label = if device.muted {
            t("audio-card-unmute")
        } else {
            t("audio-card-mute")
        };
        let mute_button = gtk::Button::builder()
            .icon_name(mute_icon)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .tooltip_text(&mute_label)
            .build();

        {
            let cb = action_callback.clone();
            let device_urn = urn.clone();
            mute_button.connect_clicked(move |_| {
                cb(
                    device_urn.clone(),
                    "toggle-mute".to_string(),
                    serde_json::json!({}),
                );
            });
        }

        info_row.add_suffix(&delete_button);
        info_row.add_suffix(&mute_button);
        root.append(&info_row);

        let slider_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .margin_start(48)
            .margin_end(12)
            .margin_bottom(4)
            .build();

        let slider = gtk::Scale::builder()
            .orientation(gtk::Orientation::Horizontal)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        slider.set_range(0.0, 1.0);
        slider.set_value(device.volume);
        slider.set_draw_value(false);

        let scale_wrapper = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        scale_wrapper.set_hexpand(true);
        scale_wrapper.append(&slider);

        slider_row.append(&scale_wrapper);
        root.append(&slider_row);

        let interacting: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let pointer_down: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let pending_value: Rc<RefCell<Option<f64>>> = Rc::new(RefCell::new(None));
        let debounce_source: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

        let cb = action_callback.clone();
        let device_urn = urn.clone();
        let interacting_vc = interacting.clone();
        let pointer_down_vc = pointer_down.clone();
        let debounce_source_vc = debounce_source.clone();
        let pending_vc = pending_value.clone();
        let slider_vc = slider.clone();

        let handler_id_holder: Rc<RefCell<Option<glib::SignalHandlerId>>> =
            Rc::new(RefCell::new(None));
        let handler_id_holder_vc = handler_id_holder.clone();

        let raw_handler_id = slider.connect_value_changed(move |scale| {
            if !*pointer_down_vc.borrow() {
                *interacting_vc.borrow_mut() = true;
                if let Some(src) = debounce_source_vc.borrow_mut().take() {
                    src.remove();
                }
                let interacting_d = interacting_vc.clone();
                let pending_d = pending_vc.clone();
                let slider_d = slider_vc.clone();
                let debounce_inner = debounce_source_vc.clone();
                let holder_d = handler_id_holder_vc.clone();
                let src = glib::timeout_add_local_once(
                    std::time::Duration::from_millis(200),
                    move || {
                        *debounce_inner.borrow_mut() = None;
                        *interacting_d.borrow_mut() = false;
                        if let Some(v) = pending_d.borrow_mut().take()
                            && let Some(ref hid) = *holder_d.borrow()
                        {
                            slider_d.block_signal(hid);
                            slider_d.set_value(v);
                            slider_d.unblock_signal(hid);
                        }
                    },
                );
                *debounce_source_vc.borrow_mut() = Some(src);
            }
            cb(
                device_urn.clone(),
                "set-volume".to_string(),
                serde_json::json!({ "value": scale.value() }),
            );
        });

        *handler_id_holder.borrow_mut() = Some(raw_handler_id);

        let slider_handler_id: Rc<glib::SignalHandlerId> = Rc::new(
            handler_id_holder
                .borrow_mut()
                .take()
                .expect("handler_id must be stored"),
        );

        let gesture = gtk::GestureClick::new();

        let interacting_pressed = interacting.clone();
        let pointer_down_pressed = pointer_down.clone();
        let debounce_pressed = debounce_source.clone();
        gesture.connect_pressed(move |_, _, _, _| {
            *pointer_down_pressed.borrow_mut() = true;
            *interacting_pressed.borrow_mut() = true;
            if let Some(src) = debounce_pressed.borrow_mut().take() {
                src.remove();
            }
        });

        let interacting_released = interacting.clone();
        let pointer_down_released = pointer_down.clone();
        let pending_released = pending_value.clone();
        let debounce_released = debounce_source.clone();
        let slider_released = slider.clone();
        let handler_released = slider_handler_id.clone();
        gesture.connect_released(move |_, _, _, _| {
            *pointer_down_released.borrow_mut() = false;
            schedule_interaction_end(
                &debounce_released,
                &interacting_released,
                &pending_released,
                &slider_released,
                &handler_released,
                100,
            );
        });

        let interacting_cancel = interacting.clone();
        let pointer_down_cancel = pointer_down.clone();
        let pending_cancel = pending_value.clone();
        let debounce_cancel = debounce_source.clone();
        let slider_cancel = slider.clone();
        let handler_cancel = slider_handler_id.clone();
        gesture.connect_cancel(move |_, _| {
            *pointer_down_cancel.borrow_mut() = false;
            schedule_interaction_end(
                &debounce_cancel,
                &interacting_cancel,
                &pending_cancel,
                &slider_cancel,
                &handler_cancel,
                100,
            );
        });

        scale_wrapper.add_controller(gesture);

        VirtualDeviceRow {
            root,
            row: info_row,
            slider,
            slider_handler_id,
            interacting,
            pending_value,
            pointer_down,
            debounce_source,
            mute_button,
        }
    }
}

/// Show a dialog to create a virtual device with type selector.
fn show_create_dialog(
    parent: Option<&gtk::Window>,
    action_callback: &EntityActionCallback,
    kind: AudioDeviceKind,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(t("audio-create-device-title"))
        .close_response("cancel")
        .default_response("create")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("create", &t("audio-create-virtual-sink"));
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();

    let type_model = gtk::StringList::new(&[
        &t("audio-virtual-type-sink"),
        &t("audio-virtual-type-source"),
        &t("audio-virtual-type-duplex"),
    ]);
    let type_combo = adw::ComboRow::builder()
        .title(t("audio-virtual-device-type"))
        .model(&type_model)
        .build();

    let initial = u32::from(kind == AudioDeviceKind::Input);
    type_combo.set_selected(initial);
    dialog.set_response_label("create", &action_name_for_create_kind(initial).1);
    let entry = adw::EntryRow::builder()
        .title(t("audio-create-device-label"))
        .build();
    entry.set_text(&t("audio-create-device-label-placeholder"));
    entry.select_region(0, -1);

    let group = adw::PreferencesGroup::new();
    group.add(&type_combo);
    group.add(&entry);
    content.append(&group);

    dialog.set_extra_child(Some(&content));

    dialog.set_response_enabled("create", !entry.text().is_empty());

    {
        let dialog = dialog.downgrade();
        type_combo.connect_selected_notify(move |combo| {
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let (_, label) = action_name_for_create_kind(combo.selected());
            dialog.set_response_label("create", &label);
        });
    }

    {
        let dialog = dialog.downgrade();
        entry.connect_changed(move |e| {
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            dialog.set_response_enabled("create", !e.text().is_empty());
        });
    }

    // The page dispatcher already tracks action results and displays errors.
    let cb = action_callback.clone();
    dialog.connect_response(Some("create"), move |_, _| {
        let (action, _) = action_name_for_create_kind(type_combo.selected());
        cb(
            Urn::new("audio", "audio-device", "virtual"),
            action.into(),
            serde_json::json!({"label":entry.text().as_str()}),
        );
    });

    let parent_widget: Option<&gtk::Widget> = parent.map(gtk::prelude::Cast::upcast_ref);
    dialog.present(parent_widget);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "manual memory probe: requires a private GTK display"]
    fn dialog_memory_probe() {
        adw::init().expect("dialog memory probe");
        gtk::Settings::default()
            .expect("dialog memory probe")
            .set_gtk_enable_animations(false);
        let parent = adw::Window::new();
        parent.present();
        let cb: EntityActionCallback = Rc::new(|_, _, _| panic!("cancel must not dispatch"));
        let settle = || {
            let l = glib::MainLoop::new(None, false);
            glib::timeout_add_local_once(std::time::Duration::from_millis(32), {
                let l = l.clone();
                move || l.quit()
            });
            l.run();
        };
        for i in 1..=600 {
            show_create_dialog(Some(parent.upcast_ref()), &cb, AudioDeviceKind::Input);
            settle();
            let dialog = parent.visible_dialog().expect("dialog memory probe");
            let weak = dialog.downgrade();
            dialog.close();
            drop(dialog);
            settle();
            assert!(weak.upgrade().is_none(), "dialog {i} retained");
            if i % 100 == 0 {
                let mem = std::fs::read_to_string("/proc/self/smaps_rollup").expect("dialog memory probe");
                println!(
                    "cycles={i} {}",
                    mem.lines()
                        .filter(|l| l.starts_with("Rss:") || l.starts_with("Private_Dirty:"))
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
        }
        parent.close();
    }

    #[test]
    fn create_kind_maps_to_actions() {
        assert_eq!(action_name_for_create_kind(0).0, "create-sink");
        assert_eq!(action_name_for_create_kind(1).0, "create-source");
        assert_eq!(action_name_for_create_kind(2).0, "create-duplex");
    }
}
