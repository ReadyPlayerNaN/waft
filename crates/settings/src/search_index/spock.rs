use super::*;
use serde_json::json;
#[path = "../../../../spec/trace.rs"]
mod trace;
#[test]
fn hidden_dynamic_section_does_not_resurrect_stale_rows() {
    let mut trace = trace::Trace::new("view_rows_settings");
    let mut index = SearchIndex::new();
    index.add_input_deferred("wifi", "WiFi", "Known", "Alpha", "alpha");
    let mut observe = |step, idx: &SearchIndex, expected: Option<&str>| {
        let rows = idx.search("known");
        let visible = !rows.is_empty();
        let consistent = rows.len() == usize::from(expected.is_some())
            && rows.first().and_then(|r| r.input_title.as_deref()) == expected;
        trace.record(
            step,
            json!([]),
            json!({"visible":visible,"consistent":consistent}),
        );
        assert!(consistent);
    };
    observe("init", &index, Some("Alpha"));
    index.set_page_visible("wifi", false);
    index.remove_entries("wifi", "Known");
    index.add_input_deferred("wifi", "WiFi", "Known", "Beta", "beta");
    observe("remove", &index, None);
    index.set_page_visible("wifi", true);
    observe("update", &index, Some("Beta"));
}
