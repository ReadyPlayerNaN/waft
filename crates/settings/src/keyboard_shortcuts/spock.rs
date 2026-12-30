use super::*;
use crate::startup::entry_dialog::{format_arguments, shell_words_split};
use serde_json::json;

#[path = "../../../../spec/trace.rs"]
mod trace;

fn edit_shortcut(name: &str, property: &str, value: &str) {
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path().join("config.kdl");
    std::fs::write(&path, format!("binds {{\n    Mod+T {{ spawn \"terminal\"; }}\n    Mod+K {property}={value} {{ spawn \"player\" \"next\"; }}\n}}\n")).expect("config");
    let mut trace = trace::Trace::new(name);
    let mut observe = |step| {
        let file = KdlConfigFile::load(&path).expect("reload");
        let shortcuts = file.doc().nodes()[0].children().expect("bindings").nodes();
        let raw = shortcuts
            .iter()
            .find(|node| node.name().value() == "Mod+K")
            .expect("read-only shortcut");
        let preserved = raw.entries().iter().any(|entry| {
            entry.name().is_some_and(|n| n.value() == property)
                && entry.value().to_string().trim_start_matches('#') == value
        });
        let action = raw.children().and_then(|doc| doc.nodes().first());
        let intact = preserved
            && action.is_some_and(|a| {
                a.name().value() == "spawn"
                    && a.entries()
                        .iter()
                        .map(|e| e.value().as_string())
                        .eq([Some("player"), Some("next")])
            });
        let edited = shortcuts.iter().any(|node| node.name().value() == "Mod+Y");
        trace.record(step, json!([]), json!({"edited":edited,"intact":intact}));
        assert_eq!(edited, step == "edit");
        assert!(intact, "lost {property} or action on {step}");
    };
    observe("init");
    for (step, key) in [("edit", "Y"), ("restore", "T")] {
        let mut loaded = load_binds(&path).expect("load");
        loaded.entries[0].key = key.into();
        save_binds(&path, &loaded.entries, &loaded.raw).expect("save");
        observe(step);
    }
}

#[test]
fn read_only_shortcut_keeps_its_action_and_cooldown() {
    edit_shortcut("shortcut_edit_cooldown", "cooldown-ms", "150");
}

#[test]
fn unsupported_bind_property_survives_other_edits() {
    edit_shortcut("shortcut_edit_property", "allow-inhibiting", "false");
}

#[test]
fn startup_and_spawn_argument_fields_are_lossless() {
    let mut trace = trace::Trace::new("editor_args_quotes");
    let original = ["two words", "", "O'Brien", r#"a\b\"c"#].map(String::from);
    let mut args = original.to_vec();
    for step in ["init", "confirm", "confirm"] {
        if step == "confirm" {
            args = shell_words_split(&format_arguments(&args));
        }
        trace.record(
            step,
            json!([]),
            json!({"count":args.len(),"same":args==original}),
        );
        assert_eq!(args, original);
    }
}
