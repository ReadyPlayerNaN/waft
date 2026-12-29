use super::*;
use crate::store::{Event, WindowRef, apply};
use serde_json::json;
#[path = "../../../../../spec/trace.rs"]
mod trace;

fn replay(name: &str, steps: &[&str], active: bool) {
    let state = Arc::new(std::sync::Mutex::new(State::new(true, true, 300, 30)));
    let db = Persist::open_at(std::path::Path::new(":memory:"), state.clone());
    let mut trace = trace::Trace::new(name);
    for (n, action) in std::iter::once("init")
        .chain(steps.iter().copied())
        .enumerate()
    {
        let event = match action {
            "init" => None,
            "focus" => Some(Event::FocusChanged {
                window: WindowRef {
                    id: "a".into(),
                    app_id: "editor".into(),
                    title: "doc".into(),
                    workspace_id: None,
                    project: None,
                },
            }),
            "close" => Some(Event::FocusClosed),
            "background_title" => Some(Event::TitleChanged {
                window_id: "b".into(),
                title: "other".into(),
            }),
            "idle" => Some(Event::Idled),
            "resume" => Some(Event::Resumed),
            "lock" => Some(Event::Locked),
            "unlock" => Some(Event::Unlocked),
            _ => panic!("unknown event"),
        };
        let closed =
            event.and_then(|event| apply(&mut state.lock_or_recover(), event, n as i64 * 400_000));
        if let Some(row) = closed {
            db.insert_interval(&row);
        }
        db.sync_current();
        let s = state.lock_or_recover();
        let phase = match &s.phase {
            Phase::None => "Empty",
            Phase::Active(_) => "Active",
            Phase::Idle => "Idle",
            Phase::Locked => "Locked",
        };
        let correct = s.last_focus.as_ref().is_none_or(|w| w.title == "doc")
            && !matches!(&s.phase, Phase::Active(a) if a.title != "doc");
        trace.record(
            action,
            json!([]),
            json!({"phase":phase,"remembered":s.last_focus.is_some(),"correct_title":correct}),
        );
    }
    let conn = db.conn.lock_or_recover();
    let current: Vec<String> = conn
        .as_ref()
        .expect("memory database")
        .prepare("SELECT title FROM current WHERE kind='active'")
        .expect("current")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<rusqlite::Result<_>>()
        .expect("titles");
    assert_eq!(
        current,
        if active {
            vec!["doc".to_owned()]
        } else {
            vec![]
        }
    );
}

#[test]
fn closed_focus_stays_closed_after_unlock() {
    replay(
        "activity_closed",
        &["focus", "close", "lock", "unlock"],
        false,
    );
}

#[test]
fn background_title_does_not_follow_idle_resume() {
    replay(
        "activity_title",
        &["focus", "idle", "background_title", "resume"],
        true,
    );
}

#[test]
fn live_focus_returns_after_lock() {
    replay("activity_live", &["focus", "idle", "lock", "unlock"], true);
}
