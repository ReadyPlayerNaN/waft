use super::*;
use serde_json::json;
use waft_protocol::{AppNotification, Urn};
#[path = "../../../../../spec/trace.rs"]
mod trace;
#[test]
fn cached_brightness_precedes_subscription() {
    let mut t = trace::Trace::new("monitor_rows_overview");
    let store = Rc::new(EntityStore::new());
    let urn = Urn::new("brightness", "display", "ddc:1");
    let rendered = Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut check = |step: &str, expected: bool| {
        let rows = rendered.borrow();
        let slider = !rows.is_empty();
        let stale = if expected {
            *rows != vec![(urn.clone(), 0.45)]
        } else {
            slider
        };
        t.record(
            step,
            json!([false, expected]),
            json!({"output":false,"slider":slider,"stale":stale}),
        );
        assert!(!stale);
    };
    check("init", false);
    store.handle_notification(AppNotification::EntityUpdated {
        urn: urn.clone(),
        entity_type: None,
        data: json!(entity::display::Display {
            name: "panel".into(),
            kind: entity::display::DisplayKind::External,
            connector: Some("DP-1".into()),
            brightness: 0.45
        }),
    });
    let target = rendered.clone();
    let initial = subscribe_displays(&store, move |rows| {
        *target.borrow_mut() = rows
            .into_iter()
            .map(|(urn, d)| (urn, d.brightness))
            .collect()
    });
    initial();
    check("snapshot", true);
    store.handle_notification(AppNotification::EntityRemoved {
        urn: urn.clone(),
        entity_type: None,
    });
    check("snapshot", false);
}
