use super::*;
use crate::fuzzy::fuzzy_score;
use serde_json::json;

#[path = "../../../../spec/trace.rs"]
mod trace;

mod catalog;

#[test]
fn workspace_ids_keep_integer_order_before_truncation() {
    let mut trace = trace::Trace::new("launcher_workspaces_precision");
    let mut index = SearchIndex::new();
    for (step, low, cap) in [
        ("init", 3, 2),
        ("adjacent", 1u64 << 53, 2),
        ("cap", 1u64 << 53, 1),
    ] {
        index.windows = vec![
            tests::make_window_entry("high", "Second", "x", false, low + 1),
            tests::make_window_entry("low", "First", "x", false, low),
        ];
        let results = rank_results(&index, "", &UsageMap::new(), false, cap);
        let ascending = results[0].urn().expect("window").id() == "low";
        trace.record(
            step,
            json!([]),
            json!({"ascending":ascending,"count":results.len()}),
        );
        assert_eq!(results.len(), cap);
        assert!(ascending, "wrong first workspace at {low}");
    }
}

#[test]
fn full_label_order_precedes_truncation() {
    let mut trace = trace::Trace::new("launcher_order_rebuild");
    let mut index = CommandIndex::new();
    for (id, label) in [("a", "Toggle Audio"), ("b", "Toggle Bluetooth")] {
        index.commands.push(tests::make_command_entry(
            "fixture", "control", id, "toggle", label, "icon", None,
        ));
    }
    let mut observe = |step, index: &CommandIndex, limit| {
        let results = rank_commands(index, "", limit);
        let first =
            matches!(&results[0], RankedResult::Command { label, .. } if label == "Toggle Audio");
        trace.record(step, json!([]), json!({"reversed":index.commands[0].urn.id()=="b", "first":first, "count":results.len()}));
        first
    };
    assert!(observe("init", &index, 2));
    index.commands.reverse();
    let full = observe("reverse", &index, 2);
    let capped = observe("limit", &index, 1);
    assert!(full && capped);
}

#[test]
fn normalized_empty_query_keeps_empty_result_order() {
    let mut trace = trace::Trace::new("empty_search_combining");
    let mut commands = CommandIndex::new();
    for (id, label) in [("b", "Beta"), ("a", "Alpha")] {
        commands.commands.push(tests::make_command_entry(
            "fixture", "control", id, "toggle", label, "icon", None,
        ));
    }
    let mut windows = SearchIndex::new();
    windows.windows = vec![
        tests::make_window_entry("b", "Beta", "b", false, 2),
        tests::make_window_entry("a", "Alpha", "a", false, 1),
    ];
    for (step, query) in [("init", ""), ("accent", "\u{301}"), ("clear", "")] {
        let sorted = |results: Vec<RankedResult>| {
            results.len() == 2 && results[0].urn().expect("URN").id() == "a"
        };
        let commands_sorted = sorted(rank_commands(&commands, query, 2));
        let windows_sorted = sorted(rank_results(&windows, query, &UsageMap::new(), false, 2));
        trace.record(
            step,
            json!([]),
            json!({"commands_sorted":commands_sorted,"windows_sorted":windows_sorted}),
        );
        assert_eq!((commands_sorted, windows_sorted), (true, true));
    }
}

#[test]
fn only_a_real_prefix_earns_the_bonus() {
    let mut trace = trace::Trace::new("launcher_match_prefix");
    let query = normalize_for_search("ab");
    let mut scores = Vec::new();
    for (step, text) in [("init", "abc"), ("middle", "cab"), ("scattered", "acb")] {
        let target = normalize_for_search(text);
        let quick = fuzzy_score_chars(&query.chars, &target.chars).expect("match");
        let (score, positions) =
            fuzzy_match_positions_chars(&query.chars, &target.chars, &target.char_map)
                .expect("positions");
        let agrees = quick == score && Some(score) == fuzzy_score("ab", text);
        let contiguous = positions[1] == positions[0] + 1;
        let bonus = score > 1.0;
        trace.record(step, json!([]), json!({"prefix":text.starts_with("ab"), "contiguous":contiguous, "agrees":agrees, "bonus":bonus}));
        assert!(agrees);
        scores.push(score);
    }
    assert!(scores[0] > scores[1] && scores[1] > scores[2], "{scores:?}");
}
