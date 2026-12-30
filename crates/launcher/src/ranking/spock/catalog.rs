use super::*;
use waft_client::EntityStore;
use waft_protocol::AppNotification;

fn observe(trace: &mut trace::Trace, step: &str, index: &SearchIndex) {
    let visible = |query| !rank_results(index, query, &UsageMap::new(), false, 10).is_empty();
    let old = visible("Alpha");
    let new = visible("Beta");
    trace.record(
        step,
        json!([]),
        json!({"old_visible":old,"new_visible":new}),
    );
    assert_eq!((old, new), (step == "init", step == "replace"));
}

#[test]
fn live_projects_replace_startup_fallback_without_stale_matches() {
    let mut trace = trace::Trace::new("launcher_catalog_projects");
    let mut index = SearchIndex::new();
    index.set_project_names(&["Alpha".into()]);
    observe(&mut trace, "init", &index);
    index.set_project_names(&["Beta".into()]);
    observe(&mut trace, "replace", &index);
    assert!(rank_results(&index, "", &UsageMap::new(), false, 10).is_empty());
    index.set_project_names(&[]);
    observe(&mut trace, "remove", &index);
}

#[test]
fn app_index_tracks_availability_and_removal() {
    let mut trace = trace::Trace::new("launcher_catalog_apps");
    let store = EntityStore::new();
    let mut index = SearchIndex::new();
    let update = |id, name, available| AppNotification::EntityUpdated {
        urn: Urn::new("fixture", "app", id),
        entity_type: Some("app".into()),
        data: json!({"name":name,"available":available,"keywords":[],"icon":"fixture"}),
    };
    store.handle_notification(update("a", "Alpha", true));
    store.handle_notification(update("b", "Beta", false));
    index.rebuild_apps(&store);
    observe(&mut trace, "init", &index);
    store.handle_notification(update("a", "Alpha", false));
    store.handle_notification(update("b", "Beta", true));
    index.rebuild_apps(&store);
    observe(&mut trace, "replace", &index);
    store.handle_notification(AppNotification::EntityRemoved {
        urn: Urn::new("fixture", "app", "b"),
        entity_type: Some("app".into()),
    });
    index.rebuild_apps(&store);
    observe(&mut trace, "remove", &index);
}
