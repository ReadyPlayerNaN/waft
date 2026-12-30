use super::*;
use filter_proto::{MatchField::*, MatchOperator::*};
fn pattern(field: MatchField, operator: MatchOperator, value: &str) -> RuleNode {
    RuleNode::Pattern(Pattern {
        field,
        operator,
        value: value.into(),
    })
}
fn group(id: &str, order: u32, children: Vec<RuleNode>) -> NotificationGroup {
    NotificationGroup {
        id: id.into(),
        name: id.into(),
        order,
        matcher: RuleCombinator {
            operator: CombinatorOperator::And,
            children,
        },
    }
}
fn check(name: &str, groups: Vec<NotificationGroup>, expected: Option<&str>) {
    let mut t = trace::Trace::new(name);
    let plugin = tests::make_plugin(Arc::new(StdMutex::new(State::new())), flume::unbounded().0);
    let mut n = tests::make_notification(1);
    n.title = Arc::from("PŘÍJEM");
    let h = plugin.filter_handle();
    t.record(
        "init",
        json!([]),
        json!({"matched":h.match_notification(&n).is_some(),"wrong":false}),
    );
    *plugin.groups.lock_or_recover() = groups;
    plugin.rebuild_matchers();
    let actual = h.match_notification(&n);
    t.record(
        "evaluate",
        json!([expected.is_some()]),
        json!({"matched":actual.is_some(),"wrong":actual.is_some() && actual.as_deref()!=expected}),
    );
    assert_eq!(actual.as_deref(), expected);
}
#[test]
fn nested_regex_matches_its_own_field() {
    let nested = group("nested", 0, vec![pattern(Title, MatchesRegex, "^PŘ")]);
    check(
        "notify_choice_nested",
        vec![group(
            "inbox",
            0,
            vec![
                pattern(AppName, MatchesRegex, "^test"),
                RuleNode::Combinator(nested.matcher),
            ],
        )],
        Some("inbox"),
    );
}
#[test]
fn following_regex_after_short_circuit() {
    let branch = RuleCombinator {
        operator: CombinatorOperator::Or,
        children: vec![
            pattern(AppName, Equals, "test-app"),
            pattern(Body, MatchesRegex, "never"),
        ],
    };
    check(
        "notify_choice_skip",
        vec![group(
            "inbox",
            0,
            vec![
                RuleNode::Combinator(branch),
                pattern(Title, MatchesRegex, "^PŘ"),
            ],
        )],
        Some("inbox"),
    );
}
#[test]
fn invalid_negative_regex_does_not_match_all() {
    check(
        "notify_choice_invalid",
        vec![group("bad", 0, vec![pattern(Body, NotMatchesRegex, "[")])],
        None,
    );
}
#[test]
fn case_insensitive_equality_for_localized_title() {
    check(
        "notify_choice_case",
        vec![group(
            "inbox",
            0,
            vec![
                pattern(Title, Equals, "příjem"),
                pattern(Title, NotEquals, "odesláno"),
            ],
        )],
        Some("inbox"),
    );
}
#[test]
fn lower_order_wins_over_broad_rule() {
    check(
        "notify_choice_order",
        vec![
            group("broad", 10, vec![]),
            group("inbox", 1, vec![pattern(AppName, Equals, "test-app")]),
        ],
        Some("inbox"),
    );
}
