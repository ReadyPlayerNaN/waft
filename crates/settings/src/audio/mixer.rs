//! Reconcile stable per-track controls. Values are read back from the server.
use crate::{i18n::t, subscription::subscribe_entities};
use adw::prelude::*;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::{
    Urn,
    entity::audio::{MIXER_ENTITY_TYPE, MixerTrack},
};
struct Row {
    root: adw::ExpanderRow,
    channels: Vec<(String, adw::SpinRow)>,
    dest: Option<(adw::ComboRow, Vec<(u32, String)>)>,
    mute: Option<adw::SwitchRow>,
    busy: Rc<Cell<bool>>,
    confirmed: Rc<RefCell<MixerTrack>>,
}
impl Row {
    fn build(u: &Urn, v: &MixerTrack, cb: &EntityActionCallback, stream: bool) -> Self {
        let root = adw::ExpanderRow::builder()
            .title(&v.name)
            .use_markup(false)
            .expanded(stream)
            .build();
        let busy = Rc::new(Cell::new(false));
        let confirmed = Rc::new(RefCell::new(v.clone()));
        let mut channels = Vec::new();
        for (ch, _) in &v.channels {
            let row = adw::SpinRow::with_range(0., 150., 1.);
            row.set_title(&format!("{ch} (%)"));
            root.add_row(&row);
            let (guard, cb, u, ch) = (busy.clone(), cb.clone(), u.clone(), ch.clone());
            let last = confirmed.clone();
            row.connect_value_notify(move |r| {
                if guard.get() {
                    return;
                }
                let Some(raw) = last
                    .borrow()
                    .channels
                    .iter()
                    .find(|(k, _)| k == &ch)
                    .map(|(_, v)| *v)
                else {
                    return;
                };
                let old = (raw as f64 * 100. / 65536.).round();
                let next = r.value();
                if next == old {
                    return;
                }
                guard.set(true);
                r.set_value(old);
                guard.set(false);
                cb(
                    u.clone(),
                    "set-channel".into(),
                    serde_json::json!({"channel":ch,"gain":(next*65536./100.).round() as u32}),
                );
            });
            channels.push((ch_from_title(channels.len(), v), row));
        }
        let mute = stream.then(|| {
            let row = adw::SwitchRow::builder().title(t("mixer-mute")).build();
            root.add_row(&row);
            let (guard, cb, u) = (busy.clone(), cb.clone(), u.clone());
            let last = confirmed.clone();
            row.connect_active_notify(move |r| {
                let requested = r.is_active();
                let old = last.borrow().muted;
                if !guard.get() && requested != old {
                    guard.set(true);
                    r.set_active(old);
                    guard.set(false);
                    cb(
                        u.clone(),
                        "set-muted".into(),
                        serde_json::json!({"muted":requested}),
                    );
                }
            });
            row
        });
        let dest = stream.then(|| {
            let names: Vec<_> = v.destinations.iter().map(|(_, n)| n.as_str()).collect();
            let row = adw::ComboRow::builder()
                .title(t("audio-device-choice"))
                .model(&gtk::StringList::new(&names))
                .build();
            root.add_row(&row);
            let (guard, cb, u, choices) =
                (busy.clone(), cb.clone(), u.clone(), v.destinations.clone());
            let last = confirmed.clone();
            row.connect_selected_notify(move |r| {
                if !guard.get()
                    && let Some((id, _)) = choices.get(r.selected() as usize)
                    && Some(*id) != last.borrow().destination
                {
                    let old = choices
                        .iter()
                        .position(|(id, _)| Some(*id) == last.borrow().destination)
                        .map_or(gtk::INVALID_LIST_POSITION, |i| i as u32);
                    guard.set(true);
                    r.set_selected(old);
                    guard.set(false);
                    cb(
                        u.clone(),
                        "move".into(),
                        serde_json::json!({"destination":id}),
                    );
                }
            });
            (row, v.destinations.clone())
        });
        Self {
            root,
            channels,
            mute,
            dest,
            busy,
            confirmed,
        }
    }
    fn update(&self, v: &MixerTrack) {
        self.busy.set(true);
        *self.confirmed.borrow_mut() = v.clone();
        self.root.set_title(&v.name);
        for ((_, r), (_, gain)) in self.channels.iter().zip(&v.channels) {
            r.set_sensitive(v.writable);
            r.set_value((*gain as f64 * 100. / 65536.).round());
        }
        if let Some(row) = &self.mute {
            row.set_active(v.muted);
        }
        if let Some((r, opts)) = &self.dest {
            r.set_selected(
                opts.iter()
                    .position(|(id, _)| Some(*id) == v.destination)
                    .map_or(gtk::INVALID_LIST_POSITION, |i| i as u32),
            );
        }
        self.busy.set(false);
    }
}
fn ch_from_title(i: usize, v: &MixerTrack) -> String {
    v.channels[i].0.clone()
}
pub fn section(
    kind: &'static str,
    store: &Rc<EntityStore>,
    cb: &EntityActionCallback,
) -> adw::PreferencesGroup {
    let stream = kind.contains('-');
    let group = adw::PreferencesGroup::builder()
        .title(t(match kind {
            "sink-input" => "mixer-playback",
            "source-output" => "mixer-recording",
            _ => "mixer-channels",
        }))
        .build();
    let empty = adw::ActionRow::builder().title(t("mixer-empty")).build();
    group.add(&empty);
    group.set_visible(stream);
    let g = group.clone();
    let rows = Rc::new(RefCell::new(HashMap::<Urn, Row>::new()));
    let cb = cb.clone();
    subscribe_entities::<MixerTrack, _>(store, MIXER_ENTITY_TYPE, move |mut tracks| {
        tracks.retain(|(_, t)| t.kind == kind);
        tracks.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        empty.set_visible(tracks.is_empty());
        g.set_visible(stream || !tracks.is_empty());
        let mut rows = rows.borrow_mut();
        rows.retain(|u, row| {
            let keep = tracks.iter().any(|(id, t)| {
                id == u
                    && t.channels
                        .iter()
                        .map(|c| &c.0)
                        .eq(row.channels.iter().map(|c| &c.0))
                    && row
                        .dest
                        .as_ref()
                        .is_none_or(|(_, ds)| ds == &t.destinations)
            });
            if !keep {
                g.remove(&row.root);
            }
            keep
        });
        for (u, v) in tracks {
            let row = rows.entry(u.clone()).or_insert_with(|| {
                let row = Row::build(&u, &v, &cb, stream);
                g.add(&row.root);
                row
            });
            row.update(&v);
        }
    });
    group
}
