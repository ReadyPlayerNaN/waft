use super::*;
use serde_json::json;
#[path = "../../../../spec/trace.rs"]
mod trace;

#[test]
fn lowercase_expansion_keeps_original_highlight_indices() {
    let mut trace = trace::Trace::new("launcher_unicode_expansion");
    for (step, target) in [("init", "Ix"), ("expand", "İx")] {
        let (_, positions) = fuzzy_match_positions("x", target).expect("suffix");
        let matched = positions
            .iter()
            .all(|&pos| target.chars().nth(pos) == Some('x'));
        let markup = build_highlight_markup(target, &positions);
        let exact = markup.ends_with("</span>x");
        trace.record(step, json!([]), json!({"matched":matched,"exact":exact}));
        assert_eq!(positions, [1]);
        assert!(exact);
    }
}
