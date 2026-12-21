//! Live node-and-cable view. Port hit targets and painted cables share one layout.
use crate::i18n::t;
use gtk::prelude::*;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::{
    Urn,
    entity::audio::{AudioGraph, GRAPH_ENTITY_TYPE, GraphPort},
};

struct Socket {
    serial: u64,
    x: f64,
    y: f64,
    output: bool,
}
struct Block<'a> {
    label: &'a str,
    ports: Vec<&'a GraphPort>,
    output: bool,
    top: f64,
}
fn layout(graph: &AudioGraph) -> (Vec<Block<'_>>, f64) {
    let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for p in &graph.ports {
        groups.entry((p.output, &p.node)).or_default().push(p);
    }
    let mut y = [8., 8.];
    let mut blocks = Vec::new();
    for ((output, _), mut ports) in groups {
        ports.sort_by_key(|p| &p.port);
        let i = usize::from(output);
        let top = y[i];
        y[i] += 44. + ports.len() as f64 * 23.;
        blocks.push(Block {
            label: &ports[0].label,
            ports,
            output,
            top,
        });
    }
    (blocks, y[0].max(y[1]))
}
fn socket_positions(graph: &AudioGraph, width: f64) -> Vec<Socket> {
    layout(graph)
        .0
        .into_iter()
        .flat_map(|b| {
            b.ports.into_iter().enumerate().map(move |(i, p)| Socket {
                serial: p.serial,
                x: if b.output { width * 0.40 } else { width * 0.60 },
                y: b.top + 38. + 23. * i as f64,
                output: b.output,
            })
        })
        .collect()
}
fn save_dialog(parent: &gtk::Button, graph: &AudioGraph, cb: &EntityActionCallback) {
    use adw::prelude::*;
    let dialog = adw::AlertDialog::builder()
        .heading(t("patchbay-name"))
        .close_response("cancel")
        .default_response("save")
        .build();
    dialog.add_response("cancel", &t("notif-cancel"));
    dialog.add_response("save", &t("notif-save"));
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("save", false);
    let contents = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let entry = gtk::Entry::builder()
        .placeholder_text(t("patchbay-name"))
        .activates_default(true)
        .build();
    entry.connect_changed({
        let dialog = dialog.downgrade();
        move |e| {
            if let Some(d) = dialog.upgrade() {
                d.set_response_enabled("save", !e.text().trim().is_empty());
            }
        }
    });
    contents.append(&entry);
    let auto = gtk::CheckButton::with_label(&t("patchbay-auto"));
    contents.append(&auto);
    let advanced = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let cables = gtk::CheckButton::with_label(&t("patchbay-exact"));
    advanced.append(&cables);
    let mut seen = BTreeSet::new();
    let mut checks = Vec::new();
    for port in graph
        .ports
        .iter()
        .filter(|p| p.hardware && seen.insert(p.node.clone()))
    {
        let check =
            gtk::CheckButton::with_label(&format!("{}: {}", t("patchbay-connection"), port.label));
        advanced.append(&check);
        checks.push((port.node.clone(), check));
    }
    contents.append(
        &gtk::Expander::builder()
            .label(t("nlc-advanced"))
            .child(&advanced)
            .build(),
    );
    dialog.set_extra_child(Some(&contents));
    dialog.connect_response(Some("save"),{let cb=cb.clone();move|_,_|{let connections:Vec<_>=checks.iter().filter(|(_,c)|c.is_active()).map(|(n,_)|n).collect();cb(Urn::new("audio",GRAPH_ENTITY_TYPE,"live"),"save-preset".into(),serde_json::json!({"name":entry.text().trim(),"auto":auto.is_active(),"cables":cables.is_active(),"connections":connections}));}});
    dialog.present(Some(parent));
}

/// The menu reports the confirmed active profile; choosing a name recalls it immediately.
pub fn profiles(
    store: &Rc<EntityStore>,
    cb: &EntityActionCallback,
    editor: bool,
) -> adw::PreferencesGroup {
    use adw::prelude::*;
    let group = adw::PreferencesGroup::builder()
        .title(t("patchbay-routing"))
        .build();
    let row = adw::ActionRow::builder()
        .title(t("patchbay-active"))
        .subtitle(t("patchbay-unavailable"))
        .build();
    group.add(&row);
    let button = gtk::MenuButton::builder()
        .sensitive(false)
        .label(t("patchbay-switch"))
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&button);
    let actions = gtk::gio::SimpleActionGroup::new();
    let apply = gtk::gio::SimpleAction::new("apply", Some(gtk::glib::VariantTy::STRING));
    apply.connect_activate({
        let cb = cb.clone();
        move |_, value| {
            if let Some(name) = value.and_then(|v| v.str()) {
                cb(
                    Urn::new("audio", GRAPH_ENTITY_TYPE, "live"),
                    "apply-preset".into(),
                    serde_json::json!({"name":name}),
                );
            }
        }
    });
    actions.add_action(&apply);
    button.insert_action_group("profile", Some(&actions));
    let active = Rc::new(RefCell::new(None::<String>));
    let delete = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .sensitive(false)
        .tooltip_text(t("patchbay-delete"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    if editor {
        row.add_suffix(&delete);
    }
    delete.connect_clicked({
        let active = active.clone();
        let cb = cb.clone();
        move |b| {
            let Some(name) = active.borrow().clone() else {
                return;
            };
            let dialog = adw::AlertDialog::builder()
                .heading(t("patchbay-delete"))
                .body(&name)
                .build();
            dialog.add_response("cancel", &t("notif-cancel"));
            dialog.add_response("delete", &t("patchbay-delete"));
            dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
            dialog.connect_response(Some("delete"), {
                let cb = cb.clone();
                move |_, _| {
                    cb(
                        Urn::new("audio", GRAPH_ENTITY_TYPE, "live"),
                        "delete-preset".into(),
                        serde_json::json!({"name":name}),
                    );
                }
            });
            dialog.present(Some(b));
        }
    });
    let previous = Rc::new(RefCell::new(Vec::<String>::new()));
    crate::subscription::subscribe_entities::<AudioGraph, _>(
        store,
        GRAPH_ENTITY_TYPE,
        move |entities| {
            let graph = entities.first().map(|(_, g)| g);
            let names = graph.map_or(&[][..], |g| g.presets.as_slice());
            let current = graph.and_then(|g| g.active.clone());
            row.set_subtitle(&gtk::glib::markup_escape_text(
                current.as_deref().unwrap_or(&t(if graph.is_none() {
                    "patchbay-unavailable"
                } else {
                    "patchbay-no-profile"
                })),
            ));
            delete.set_sensitive(current.is_some());
            *active.borrow_mut() = current;
            button.set_sensitive(!names.is_empty());
            if names != previous.borrow().as_slice() {
                let menu = gtk::gio::Menu::new();
                for name in names {
                    let item = gtk::gio::MenuItem::new(Some(name), None);
                    item.set_action_and_target_value(
                        Some("profile.apply"),
                        Some(&name.to_variant()),
                    );
                    menu.append_item(&item);
                }
                button.set_menu_model(Some(&menu));
                *previous.borrow_mut() = names.to_vec();
            }
        },
    );
    group
}
pub fn section(store: &Rc<EntityStore>, cb: &EntityActionCallback) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
    root.set_visible(false);
    let title = gtk::Label::builder()
        .label(t("patchbay-title"))
        .xalign(0.)
        .css_classes(["title-3"])
        .build();
    root.append(&title);
    let help = gtk::Label::builder()
        .label(t("patchbay-help"))
        .wrap(true)
        .xalign(0.)
        .build();
    root.append(&help);
    let drawing = gtk::DrawingArea::builder()
        .content_width(520)
        .content_height(200)
        .hexpand(true)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .height_request(340)
        .child(&drawing)
        .build();
    root.append(&scroll);
    let graph = Rc::new(RefCell::new(AudioGraph::default()));
    let selected = Rc::new(Cell::new(None::<u64>));
    drawing.set_draw_func({
        let graph = graph.clone();
        let selected = selected.clone();
        move |widget, c, w, _| {
            let graph = graph.borrow();
            let w = w as f64;
            let color = widget.color();
            let fg = (
                color.red() as f64,
                color.green() as f64,
                color.blue() as f64,
            );
            let sockets = socket_positions(&graph, w);
            let positions: BTreeMap<_, _> = sockets.iter().map(|s| (s.serial, s)).collect();
            c.set_line_width(2.);
            c.set_source_rgb(0.25, 0.64, 0.77);
            for (a, b) in &graph.cables {
                if let (Some(a), Some(b)) = (positions.get(a), positions.get(b)) {
                    c.move_to(a.x, a.y);
                    c.curve_to(w * 0.51, a.y, w * 0.49, b.y, b.x, b.y);
                    let _ = c.stroke();
                }
            }
            for b in layout(&graph).0 {
                let x = if b.output { 4. } else { w * 0.60 };
                let width = w * 0.40 - 5.;
                c.set_source_rgba(fg.0, fg.1, fg.2, 0.09);
                c.rectangle(x, b.top, width, 28. + 23. * b.ports.len() as f64);
                let _ = c.fill();
                let _ = c.save();
                c.rectangle(
                    x + 10.,
                    b.top,
                    width - 20.,
                    32. + 23. * b.ports.len() as f64,
                );
                c.clip();
                c.set_source_rgb(fg.0, fg.1, fg.2);
                c.set_font_size(13.);
                c.move_to(x + 12., b.top + 18.);
                let _ = c.show_text(b.label);
                for (i, p) in b.ports.iter().enumerate() {
                    c.move_to(x + 12., b.top + 42. + 23. * i as f64);
                    let _ = c.show_text(&p.port);
                }
                let _ = c.restore();
            }
            for s in sockets {
                if selected.get() == Some(s.serial) {
                    c.set_source_rgb(1., 0.55, 0.14);
                } else {
                    c.set_source_rgb(0.19, 0.62, 0.75);
                }
                c.arc(s.x, s.y, 6., 0., std::f64::consts::TAU);
                let _ = c.fill();
            }
        }
    });
    let click = gtk::GestureClick::new();
    click.connect_released({
        let graph = graph.clone();
        let drawing = drawing.downgrade();
        let cb = cb.clone();
        let selected = selected.clone();
        move |_, _, x, y| {
            let Some(drawing) = drawing.upgrade() else {
                return;
            };
            let g = graph.borrow();
            let sockets = socket_positions(&g, drawing.width() as f64);
            let hit = sockets
                .iter()
                .find(|p| (p.x - x).abs() < 15. && (p.y - y).abs() < 12.);
            if let Some(p) = hit {
                if let Some(a) = selected
                    .get()
                    .and_then(|id| sockets.iter().find(|s| s.serial == id))
                    && a.output != p.output
                {
                    let pair = if a.output {
                        (a.serial, p.serial)
                    } else {
                        (p.serial, a.serial)
                    };
                    let action = if g.cables.contains(&pair) {
                        "disconnect"
                    } else {
                        "connect"
                    };
                    cb(
                        Urn::new("audio", GRAPH_ENTITY_TYPE, "live"),
                        action.into(),
                        serde_json::json!({"output":pair.0,"input":pair.1}),
                    );
                    selected.set(None);
                } else {
                    selected.set(Some(p.serial));
                }
            } else {
                selected.set(None);
            }
            drawing.queue_draw();
        }
    });
    drawing.add_controller(click);

    let save = gtk::Button::with_label(&t("patchbay-save"));
    save.connect_clicked({
        let graph = graph.clone();
        let cb = cb.clone();
        move |btn| save_dialog(btn, &graph.borrow(), &cb)
    });
    root.append(&save);
    crate::subscription::subscribe_entities::<AudioGraph, _>(store, GRAPH_ENTITY_TYPE, {
        let root = root.clone();
        move |entities| {
            root.set_visible(!entities.is_empty());
            if let Some((_, g)) = entities.first() {
                drawing.set_content_height(layout(g).1 as i32 + 8);
                *graph.borrow_mut() = g.clone();
                drawing.queue_draw();
            }
        }
    });
    root
}
