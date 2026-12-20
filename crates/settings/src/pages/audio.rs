//! Sound overview and direction-specific device pages.
use crate::{
    audio::{
        device_card::{AudioDeviceCard, AudioDeviceCardOutput as Event},
        patchbay,
        virtual_devices_section::VirtualDevicesSection,
    },
    i18n::t,
    sidebar::navigation_row,
    subscription::subscribe_entities,
};
use adw::prelude::*;
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::{
    Urn,
    entity::audio::{self, AudioCard, AudioDevice, AudioDeviceKind as Kind},
};
use waft_ui_gtk::widgets::slider::{SliderRenderOutput, SliderRenderProps, SliderWidget};

pub struct AudioPage;
impl AudioPage {
    pub fn page(id: &str, store: &Rc<EntityStore>, cb: &EntityActionCallback) -> gtk::Box {
        let root = crate::page_layout::page_root();
        let error = gtk::Label::builder()
            .visible(false)
            .wrap(true)
            .xalign(0.)
            .css_classes(["error"])
            .build();
        root.append(&error);
        let pending = Rc::new(RefCell::new(HashSet::new()));
        store.on_action_error({
            let pending = pending.clone();
            let error = error.clone();
            move |id, msg| {
                if pending.borrow_mut().remove(&id) {
                    error.set_text(&msg);
                    error.set_visible(true);
                }
            }
        });
        store.on_action_success({
            let p = pending.clone();
            move |id, _| {
                p.borrow_mut().remove(&id);
            }
        });
        let dispatch: EntityActionCallback = Rc::new({
            let cb = cb.clone();
            move |urn, a, p| {
                let id = cb(urn, a, p);
                if let Some(id) = id {
                    pending.borrow_mut().insert(id);
                    error.set_visible(false);
                } else {
                    error.set_text(&t("audio-virtual-action-failed"));
                    error.set_visible(true);
                }
                id
            }
        });
        match id {
            "audio" => {
                for kind in [Kind::Output, Kind::Input] {
                    root.append(&default_group(kind, store, &dispatch));
                }
                let group = patchbay::profiles(store, &dispatch, false);
                group.add(&navigation_row(
                    "audio-patchbay",
                    &t("patchbay-open"),
                    "preferences-system-symbolic",
                ));
                root.append(&group);
            }
            "audio-streams" => {
                for kind in ["sink-input", "source-output"] {
                    root.append(&crate::audio::mixer::section(kind, store, &dispatch));
                }
            }
            "audio-patchbay" => {
                root.append(&patchbay::profiles(store, &dispatch, true));
                root.append(&patchbay::section(store, &dispatch));
            }
            _ => devices(
                &root,
                if id == "audio-output" {
                    Kind::Output
                } else {
                    Kind::Input
                },
                store,
                &dispatch,
            ),
        }
        root
    }
}
fn bind_volume(
    slider: &SliderWidget,
    cb: &EntityActionCallback,
    target: impl Fn() -> Option<Urn> + 'static,
) {
    let last = RefCell::new(None::<(Urn, f64, std::time::Instant)>);
    let cb = cb.clone();
    slider.connect_output(move |event| {
        let Some(urn) = target() else { return };
        match event {
            SliderRenderOutput::ValueChanged(v) => {
                let now = std::time::Instant::now();
                if last.borrow().as_ref().is_some_and(|(u, _, at)| {
                    u == &urn && now.duration_since(*at) < std::time::Duration::from_millis(50)
                }) {
                    return;
                }
                *last.borrow_mut() = Some((urn.clone(), v, now));
                cb(urn, "set-volume".into(), json!({"value":v}));
            }
            SliderRenderOutput::ValueCommit(v) => {
                let previous = last.take();
                if previous.is_none_or(|(u, value, _)| u == urn && value != v) {
                    cb(urn, "set-volume".into(), json!({"value":v}));
                }
            }
            SliderRenderOutput::IconClick => {
                cb(urn, "toggle-mute".into(), json!({}));
            }
            _ => {}
        }
    });
}
fn default_group(
    kind: Kind,
    store: &Rc<EntityStore>,
    cb: &EntityActionCallback,
) -> adw::PreferencesGroup {
    let output = kind == Kind::Output;
    let icon = if output {
        "audio-volume-high-symbolic"
    } else {
        "audio-input-microphone-symbolic"
    };
    let group = adw::PreferencesGroup::builder()
        .title(t(if output {
            "audio-default-output"
        } else {
            "audio-default-input"
        }))
        .build();
    let model = gtk::StringList::new(&[]);
    let select = adw::ComboRow::builder()
        .title(t("audio-device-choice"))
        .subtitle(t("audio-no-device"))
        .sensitive(false)
        .model(&model)
        .build();
    group.add(&select);
    let props = |icon: &str, value, disabled| SliderRenderProps {
        icon: icon.into(),
        value,
        disabled,
        expandable: false,
        expanded: false,
    };
    let slider = SliderWidget::build(&props(icon, 0., true));
    let volume_row = gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&slider.widget())
        .build();
    volume_row.set_visible(false);
    group.add(&volume_row);
    let current = Rc::new(RefCell::new(None::<Urn>));
    bind_volume(&slider, cb, {
        let current = current.clone();
        move || current.borrow().clone()
    });
    let updating = Rc::new(Cell::new(false));
    let choices = Rc::new(RefCell::new(Vec::<(Urn, String)>::new()));
    let confirmed = Rc::new(Cell::new(gtk::INVALID_LIST_POSITION));
    select.connect_selected_notify({
        let updating = updating.clone();
        let choices = choices.clone();
        let confirmed = confirmed.clone();
        let cb = cb.clone();
        move |w| {
            if updating.get() || w.selected() == confirmed.get() {
                return;
            }
            let selected = w.selected();
            updating.set(true);
            w.set_selected(confirmed.get());
            updating.set(false);
            if let Some((urn, _)) = choices.borrow().get(selected as usize) {
                cb(urn.clone(), "set-default".into(), json!({}));
            }
        }
    });
    let slider = Rc::new(slider);
    subscribe_entities::<AudioDevice, _>(store, audio::ENTITY_TYPE, move |mut devices| {
        devices.retain(|(_, d)| d.kind == kind && d.supports_default());
        devices.sort_by(|a, b| (&a.1.name, a.0.as_str()).cmp(&(&b.1.name, b.0.as_str())));
        let next: Vec<_> = devices
            .iter()
            .map(|(u, d)| (u.clone(), d.name.clone()))
            .collect();
        updating.set(true);
        if *choices.borrow() != next {
            let names: Vec<_> = next.iter().map(|(_, n)| n.as_str()).collect();
            model.splice(0, model.n_items(), &names);
            *choices.borrow_mut() = next;
        }
        let idx = devices.iter().position(|(_, d)| d.default);
        confirmed.set(idx.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
        select.set_selected(confirmed.get());
        select.set_sensitive(!devices.is_empty());
        select.set_subtitle(&if devices.is_empty() {
            t("audio-no-device")
        } else {
            String::new()
        });
        volume_row.set_visible(idx.is_some());
        updating.set(false);
        *current.borrow_mut() = idx.map(|i| devices[i].0.clone());
        slider.widget().set_sensitive(idx.is_some());
        if let Some(i) = idx {
            let d = &devices[i].1;
            slider.update(&props(
                if d.muted {
                    if output {
                        "audio-volume-muted-symbolic"
                    } else {
                        "microphone-sensitivity-muted-symbolic"
                    }
                } else {
                    icon
                },
                d.volume,
                d.muted,
            ));
        } else {
            slider.update(&props(icon, 0., true));
        }
    });
    group.add(&navigation_row(
        if output {
            "audio-output"
        } else {
            "audio-input"
        },
        &t(if output {
            "audio-output-devices"
        } else {
            "audio-input-devices"
        }),
        icon,
    ));
    group
}
fn devices(root: &gtk::Box, kind: Kind, store: &Rc<EntityStore>, cb: &EntityActionCallback) {
    let empty = adw::ActionRow::builder()
        .title(t("audio-no-device"))
        .build();
    let physical = adw::PreferencesGroup::builder()
        .title(t(if kind == Kind::Input {
            "audio-input-devices"
        } else {
            "audio-output-devices"
        }))
        .build();
    physical.add(&empty);
    root.append(&physical);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 16);
    root.append(&list);
    // Native PipeWire and wpctl may publish endpoints without card entities.
    let endpoints = physical.clone();
    let refresh = {
        let store = Rc::downgrade(store);
        let cb = cb.clone();
        let rows = Rc::new(RefCell::new(HashMap::<
            String,
            (adw::ActionRow, Rc<SliderWidget>),
        >::new()));
        move || {
            let Some(store) = store.upgrade() else { return };
            let cards = store.get_entities_typed::<AudioCard>(audio::CARD_ENTITY_TYPE);
            let covered: HashSet<_> = cards
                .iter()
                .flat_map(|(_, c)| {
                    c.sinks
                        .iter()
                        .map(|s| s.sink_name.as_str())
                        .chain(c.sources.iter().map(|s| s.source_name.as_str()))
                })
                .collect();
            let mut seen = HashSet::new();
            let mut rows = rows.borrow_mut();
            for (urn, d) in store.get_entities_typed::<AudioDevice>(audio::ENTITY_TYPE) {
                if d.kind != kind || d.virtual_device || covered.contains(urn.id()) {
                    continue;
                }
                let key = urn.as_str().to_string();
                seen.insert(key.clone());
                let icon = if kind == Kind::Input {
                    "audio-input-microphone-symbolic"
                } else {
                    "audio-volume-high-symbolic"
                };
                let props = SliderRenderProps {
                    icon: (match (kind, d.muted) {
                        (Kind::Input, true) => "microphone-sensitivity-muted-symbolic",
                        (Kind::Output, true) => "audio-volume-muted-symbolic",
                        _ => icon,
                    })
                    .into(),
                    value: d.volume,
                    disabled: d.muted,
                    expanded: false,
                    expandable: false,
                };
                let (row, slider) = rows.entry(key).or_insert_with(|| {
                    let row = adw::ActionRow::new();
                    let slider = Rc::new(SliderWidget::build(&props));
                    bind_volume(&slider, &cb, move || Some(urn.clone()));
                    let control = slider.widget();
                    control.set_size_request(155, -1);
                    row.set_title_lines(2);
                    row.add_suffix(&control);
                    endpoints.add(&row);
                    (row, slider)
                });
                row.set_title(&gtk::glib::markup_escape_text(&d.name));
                row.set_subtitle(&if d.default {
                    t("audio-default-device")
                } else {
                    String::new()
                });
                slider.update(&props);
            }
            rows.retain(|key, (row, _)| {
                if seen.contains(key) {
                    true
                } else {
                    endpoints.remove(row);
                    false
                }
            });
            let has_cards = cards.iter().any(|(_, card)| {
                if kind == Kind::Input {
                    !card.sources.is_empty()
                } else {
                    !card.sinks.is_empty()
                }
            });
            empty.set_visible(rows.is_empty() && !has_cards);
            endpoints.set_visible(!rows.is_empty() || !has_cards);
        }
    };
    store.subscribe_type(audio::CARD_ENTITY_TYPE, refresh.clone());
    store.subscribe_type(audio::ENTITY_TYPE, refresh.clone());
    gtk::glib::idle_add_local_once(refresh);
    root.append(&crate::audio::mixer::section(
        if kind == Kind::Input {
            "source"
        } else {
            "sink"
        },
        store,
        cb,
    ));
    let virtuals = VirtualDevicesSection::new(cb, kind);
    root.append(&virtuals.root);
    subscribe_entities::<AudioDevice, _>(store, audio::ENTITY_TYPE, move |mut dev| {
        dev.retain(|(_, d)| d.kind == kind);
        virtuals.reconcile(&dev);
    });
    let rows = Rc::new(RefCell::new(HashMap::<String, AudioDeviceCard>::new()));
    let cb = cb.clone();
    subscribe_entities::<AudioCard, _>(store, audio::CARD_ENTITY_TYPE, move |cards| {
        let mut seen = HashSet::new();
        let mut rows = rows.borrow_mut();
        for (urn, mut card) in cards {
            let profile_only =
                card.sinks.is_empty() && card.sources.is_empty() && !card.profiles.is_empty();
            match kind {
                Kind::Input => card.sinks.clear(),
                Kind::Output => card.sources.clear(),
            };
            if card.sinks.is_empty() && card.sources.is_empty() && !profile_only {
                continue;
            }
            let key = urn.as_str().to_string();
            seen.insert(key.clone());
            if let Some(w) = rows.get(&key) {
                w.apply_props(&card);
                continue;
            }
            let w = AudioDeviceCard::new(&card);
            let cb = cb.clone();
            w.connect_output(move |e| {
                let (action, params) = match e {
                    Event::SetProfile(profile) => ("set-profile", json!({"profile":profile})),
                    Event::SetSinkVolume { sink, volume } => {
                        ("set-volume", json!({"sink":sink,"value":volume}))
                    }
                    Event::ToggleSinkMute { sink } => ("toggle-mute", json!({"sink":sink})),
                    Event::SetSinkDefault { sink } => ("set-default", json!({"sink":sink})),
                    Event::SetSinkPort { sink, port } => {
                        ("set-sink-port", json!({"sink":sink,"port":port}))
                    }
                    Event::SetSourceVolume { source, volume } => {
                        ("set-volume", json!({"source":source,"value":volume}))
                    }
                    Event::ToggleSourceMute { source } => ("toggle-mute", json!({"source":source})),
                    Event::SetSourceDefault { source } => ("set-default", json!({"source":source})),
                    Event::SetSourcePort { source, port } => {
                        ("set-source-port", json!({"source":source,"port":port}))
                    }
                };
                cb(urn.clone(), action.into(), params);
            });
            list.append(&w.root);
            rows.insert(key, w);
        }
        rows.retain(|k, w| {
            if seen.contains(k) {
                true
            } else {
                list.remove(&w.root);
                false
            }
        });
    });
}
