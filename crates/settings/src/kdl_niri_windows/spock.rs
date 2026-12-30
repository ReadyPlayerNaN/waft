use super::*;
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[path = "../../../../spec/trace.rs"]
mod trace;

#[test]
fn gaps_edit_preserves_nested_options_and_file_access() {
    let dir = tempfile::tempdir().expect("fixture dir");
    let path = dir.path().join("config.kdl");
    fs::write(&path, "layout {\n    gaps 4\n    shadow {\n        on\n        draw-behind-window true\n    }\n    tab-indicator {\n        place-within-column\n    }\n}\n").expect("fixture");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("permissions");
    let mut trace = trace::Trace::new("settings_layout_gaps");
    let mut observe = |step| {
        let config = load_layout_config(&path).expect("reload");
        let file = KdlConfigFile::load(&path).expect("read document");
        let layout = &file.doc().nodes()[0];
        let nested = [
            ("shadow", "draw-behind-window"),
            ("tab-indicator", "place-within-column"),
        ]
        .iter()
        .all(|(section, key)| {
            find_child(layout, section)
                .and_then(|s| find_child(s, key))
                .is_some()
        });
        let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
        trace.record(
            step,
            json!([]),
            json!({"gaps":config.gaps, "nested":nested, "private_file":mode==0o600}),
        );
        (config.gaps, nested, mode)
    };
    assert_eq!(observe("init"), (4, true, 0o600));
    let mut config = load_layout_config(&path).expect("layout");
    config.gaps = 8;
    save_layout_config(&path, &config).expect("widen");
    let wide = observe("widen");
    config.gaps = 4;
    save_layout_config(&path, &config).expect("reset");
    let reset = observe("reset");
    assert_eq!(wide, (8, true, 0o600));
    assert_eq!(reset, (4, true, 0o600));
}
