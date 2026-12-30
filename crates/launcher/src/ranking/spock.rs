use super::*;
use crate::fuzzy::fuzzy_score;
use serde_json::json;

#[path = "../../../../spec/trace.rs"]
mod trace;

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
