use super::*;
use entity::activity::PROJECT_CONFIG_ENTITY_TYPE;
use waft_protocol::AppNotification;

fn push(store: &EntityStore, projects: serde_json::Value) {
    store.handle_notification(AppNotification::EntityUpdated {
        urn: Urn::new("activity", PROJECT_CONFIG_ENTITY_TYPE, "default"),
        entity_type: None,
        data: json!({"projects":projects}),
    });
}
fn observe(trace: &mut trace::Trace, step: &str, index: &SearchIndex) {
    let visible = |query| !rank_results(index, query, &UsageMap::new(), false, 10).is_empty();
    let current = visible("Beta");
    let stale = step != "init" && visible("Alpha");
    trace.record(step, json!([]), json!({"current":current,"stale":stale}));
    assert_eq!((current, stale), (step == "apply", false));
}
fn project_flow(name: &str, cached: bool) {
    let mut trace = trace::Trace::new(name);
    let store = Rc::new(EntityStore::new());
    let index = Rc::new(RefCell::new(SearchIndex::new()));
    index.borrow_mut().set_project_names(&["Alpha".into()]);
    observe(&mut trace, "init", &index.borrow());
    let next = json!([{"name":"Beta"}]);
    if cached {
        push(&store, next.clone());
    }
    let target = index.clone();
    let initial = subscribe_projects(&store, move |names| {
        target.borrow_mut().set_project_names(&names)
    });
    initial();
    if !cached {
        assert_eq!(index.borrow().projects[0].name, "Alpha");
        push(&store, next);
    }
    observe(&mut trace, "apply", &index.borrow());
    push(&store, json!([]));
    observe(&mut trace, "clear", &index.borrow());
}
#[test]
fn project_snapshot_precedes_launcher_subscription() {
    project_flow("live_settings_cached", true);
}
#[test]
fn live_project_removal_clears_search_fallback() {
    project_flow("live_settings_delete", false);
}
#[test]
fn saved_project_config_drives_launcher_startup() {
    let mut trace = trace::Trace::new("live_settings_config");
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path().join("config.toml");
    let mut index = SearchIndex::new();
    for (step, projects) in [
        ("init", vec!["Alpha"]),
        ("apply", vec!["Beta"]),
        ("clear", vec![]),
    ] {
        let entries: Vec<_> = projects
            .into_iter()
            .map(|name| waft_config::ProjectConfig {
                name: name.into(),
                workspace: Some("desk".into()),
                browser: vec!["fixture".into()],
                env: Default::default(),
            })
            .collect();
        waft_config::save_projects(&path, &entries).expect("settings writer");
        let config = Config::load_from(&path);
        index.set_project_names(
            &config
                .projects
                .iter()
                .map(|p| p.name.clone())
                .collect::<Vec<_>>(),
        );
        assert_eq!(index.projects.len(), entries.len());
        observe(&mut trace, step, &index);
    }
}
#[test]
fn dark_mode_entity_updates_command_subtitle_then_falls_back() {
    let mut trace = trace::Trace::new("live_settings_dark");
    let store = Rc::new(EntityStore::new());
    let commands = Rc::new(RefCell::new(CommandIndex::new()));
    let target = commands.clone();
    subscribe_live(&store, "dark-mode", move |s| target.borrow_mut().rebuild(s));
    let urn = Urn::new("darkman", "dark-mode", "default");
    for (step, value) in [
        ("init", Some(false)),
        ("apply", Some(true)),
        ("clear", None),
    ] {
        store.handle_notification(match value {
            Some(active) => AppNotification::EntityUpdated {
                urn: urn.clone(),
                entity_type: None,
                data: json!(entity::display::DarkMode { active }),
            },
            None => AppNotification::EntityRemoved {
                urn: urn.clone(),
                entity_type: None,
            },
        });
        let results = rank_commands(&commands.borrow(), "Toggle Dark Mode", 1);
        let RankedResult::Command {
            subtitle,
            urn: actual,
            ..
        } = &results[0]
        else {
            panic!("expected command")
        };
        let current = subtitle.as_deref() == Some("Active");
        let stale = subtitle.as_deref()
            != value.map(|active| if active { "Active" } else { "Inactive" })
            || actual != &urn;
        trace.record(step, json!([]), json!({"current":current,"stale":stale}));
        assert!(!stale);
    }
}
