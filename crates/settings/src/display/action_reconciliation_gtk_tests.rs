//! Run this test alone under an isolated Broadway or Wayland display.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use waft_client::{EntityActionCallback, EntityStore};
use waft_protocol::{AppNotification, Urn};

use super::{dark_mode_section::DarkModeSection, night_light_section::NightLightSection};
use crate::search_index::SearchIndex;

fn descendants(root: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
    let mut widgets = Vec::new();
    let mut child = root.first_child();
    while let Some(widget) = child {
        widgets.extend(descendants(&widget));
        child = widget.next_sibling();
        widgets.push(widget);
    }
    widgets
}

fn drain() {
    let context = gtk::glib::MainContext::default();
    for _ in 0..100 {
        if !context.pending() {
            break;
        }
        context.iteration(false);
    }
}

#[test]
#[ignore = "Requires an isolated GTK display; run this test alone under Broadway or Wayland"]
fn gtk_display_controls_reconcile_failed_and_rejected_actions() {
    gtk::init().expect("GTK display");
    adw::init().expect("Adwaita");
    crate::resources::register();
    let store = Rc::new(EntityStore::new());
    let dark_urn = Urn::new("darkman", "dark-mode", "default");
    let night_urn = Urn::new("sunsetr", "night-light", "default");
    let update = |urn: Urn, data| {
        store.handle_notification(AppNotification::EntityUpdated {
            urn,
            entity_type: None,
            data,
        });
    };
    // Populate before constructing sections to exercise initial reconciliation.
    update(dark_urn.clone(), serde_json::json!({"active": false}));
    update(
        night_urn.clone(),
        serde_json::json!({
            "active": true, "period": "night", "next_transition": null,
            "presets": ["warm", "cool"], "active_preset": "warm",
        }),
    );
    let accepted = Rc::new(Cell::new(true));
    let attempts = Rc::new(Cell::new(0));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let callback: EntityActionCallback = {
        let accepted = accepted.clone();
        let attempts = attempts.clone();
        let requests = requests.clone();
        Rc::new(move |urn, action, params| {
            attempts.set(attempts.get() + 1);
            if !accepted.get() {
                return None;
            }
            let id = uuid::Uuid::new_v4();
            requests.borrow_mut().push((id, urn, action, params));
            Some(id)
        })
    };
    let search = Rc::new(RefCell::new(SearchIndex::new()));
    let dark = DarkModeSection::new(&store, &callback, &search, None);
    let night = NightLightSection::new(&store, &callback, &search, None);
    let dark_toggle = descendants(&dark.root)
        .into_iter()
        .find_map(|widget| widget.downcast::<adw::SwitchRow>().ok())
        .expect("dark toggle");
    let night_toggle = descendants(&night.root)
        .into_iter()
        .find_map(|widget| widget.downcast::<adw::SwitchRow>().ok())
        .expect("night toggle");
    let preset = descendants(&night.root)
        .into_iter()
        .find_map(|widget| widget.downcast::<adw::ComboRow>().ok())
        .expect("preset selector");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&dark.root);
    content.append(&night.root);
    let window = gtk::Window::builder().child(&content).build();
    window.present();
    drain();
    assert!(!dark_toggle.is_active());
    assert!(night_toggle.is_active());
    assert_eq!(preset.selected(), 1);
    assert_eq!(
        attempts.get(),
        0,
        "reconciliation must not dispatch actions"
    );

    let fail_latest = || {
        let id = requests.borrow().last().expect("dispatched action").0;
        store.handle_notification(AppNotification::ActionError {
            action_id: id,
            error: "backend rejected action".into(),
            error_details: None,
        });
        drain();
    };
    dark_toggle.set_active(true);
    assert_eq!(requests.borrow().last().expect("dark request").1, dark_urn);
    fail_latest();
    assert!(!dark_toggle.is_active());
    assert_eq!(attempts.get(), 1);
    night_toggle.set_active(false);
    assert_eq!(
        requests.borrow().last().expect("night request").1,
        night_urn
    );
    fail_latest();
    assert!(night_toggle.is_active());
    assert_eq!(attempts.get(), 2);
    preset.set_selected(2);
    {
        let requests = requests.borrow();
        let (_, urn, action, params) = requests.last().expect("preset request");
        assert_eq!(urn, &night_urn);
        assert_eq!(action, "select_preset");
        assert_eq!(params, &serde_json::json!("cool"));
    }
    fail_latest();
    assert_eq!(preset.selected(), 1);
    assert_eq!(attempts.get(), 3);

    // Rejected dispatch rolls back after GTK notify handlers return. This
    // catches reentrant RefCell borrows and queued duplicate action dispatch.
    accepted.set(false);
    dark_toggle.set_active(true);
    night_toggle.set_active(false);
    preset.set_selected(2);
    drain();
    assert!(!dark_toggle.is_active());
    assert!(night_toggle.is_active());
    assert_eq!(preset.selected(), 1);
    assert_eq!(attempts.get(), 6);
    assert_eq!(requests.borrow().len(), 3);

    // Transport loss releases pending optimistic controls without deleting data.
    accepted.set(true);
    dark_toggle.set_active(true);
    night_toggle.set_active(false);
    preset.set_selected(2);
    store.handle_disconnect();
    drain();
    assert!(!dark_toggle.is_active());
    assert!(night_toggle.is_active());
    assert_eq!(preset.selected(), 1);
    assert_eq!(attempts.get(), 9);

    // Success precedes the authoritative update; it must not roll back the UI.
    dark_toggle.set_active(true);
    let id = requests.borrow().last().expect("success request").0;
    store.handle_notification(AppNotification::ActionSuccess {
        action_id: id,
        data: None,
    });
    assert!(dark_toggle.is_active());
    update(dark_urn, serde_json::json!({"active": true}));
    drain();
    assert!(dark_toggle.is_active());
    assert_eq!(attempts.get(), 10);
    window.close();
    drain();
}
