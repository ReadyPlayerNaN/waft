use super::*;
use crate::widgets::app_result_row::ResultKind;
use serde_json::json;
#[path = "../../../../../spec/trace.rs"]
mod trace;
#[test]
fn no_matches_clears_keyboard_target() {
    let mut trace = trace::Trace::new("view_rows_keyboard");
    let selected = Cell::new(0);
    let current = RefCell::new(Vec::new());
    let row = AppResultRowProps {
        name: "Editor".into(),
        icon: "fixture".into(),
        kind: ResultKind::App,
        subtitle: None,
        highlight_markup: None,
    };
    for (step, query, rows) in [
        ("init", "ed", vec![row.clone()]),
        ("remove", "xyz", vec![]),
        ("update", "ed", vec![row]),
    ] {
        let visible = replace_items(&selected, &current, &rows, query);
        let consistent = current.borrow().get(selected.get()).is_some() == visible
            && current.borrow().len() == rows.len();
        trace.record(
            step,
            json!([]),
            json!({"visible":visible,"consistent":consistent}),
        );
        assert!(consistent);
    }
}
