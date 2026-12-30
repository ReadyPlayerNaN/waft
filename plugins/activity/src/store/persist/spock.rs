use super::*;
use crate::store::{Event, WindowRef, apply};
use serde_json::json;
#[path = "../../../../../spec/trace.rs"]
mod trace;
mod boundaries;

#[tokio::test]
async fn title_policy_at_close_and_recovery() {
    use waft_plugin::{EntityNotifier, Plugin};
    for (name, disable, restart) in [
        ("title_policy_control", false, None),
        ("title_policy_close", true, None),
        ("title_policy_boot", false, Some(false)),
        ("title_policy_restore", true, Some(true)),
        ("title_policy_enabled", false, Some(true)),
    ] {
        let state = Arc::new(std::sync::Mutex::new(State::new(true, true, 300, 30)));
        let db = Persist::open_at(std::path::Path::new(":memory:"), state.clone());
        let (notifier, _rx) = EntityNotifier::new_pair();
        let mut plugin =
            crate::ActivityPlugin::new(state.clone(), db.clone(), None, None, notifier);
        plugin.config_path =
            std::env::temp_dir().join(format!("activity-{}.toml", uuid::Uuid::new_v4()));
        let mut trace = trace::Trace::new(name);
        let mut observe = |action, args| {
            let logging = state.lock_or_recover().log_titles;
            let conn = db.conn.lock_or_recover();
            let (mirrored, archived, finished): (bool, bool, bool) = conn
                .as_ref()
                .expect("db")
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM current WHERE title IS NOT NULL),
                        EXISTS(SELECT 1 FROM intervals WHERE title IS NOT NULL),
                        EXISTS(SELECT 1 FROM intervals)",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .expect("title presence");
            trace.record(action, args, json!({"logging":logging,"mirrored":mirrored,"archived":archived,"finished":finished}));
            (mirrored, archived, finished)
        };
        plugin.handle_event(Event::FocusChanged {
            window: WindowRef {
                id: "one".into(),
                app_id: "editor".into(),
                title: "fixture".into(),
                workspace_id: None,
                project: None,
            },
        });
        assert_eq!(observe("init", json!([])), (true, false, false));
        if disable {
            plugin
                .handle_action(
                    waft_protocol::Urn::new("activity", "activity-status", "default"),
                    "set-log-titles".into(),
                    json!({"log_titles":false}),
                )
                .await
                .expect("disable");
            std::fs::remove_file(&plugin.config_path).expect("remove test config");
            assert_eq!(observe("disable", json!([])), (false, false, false));
        }
        let result = if let Some(logging) = restart {
            state.lock_or_recover().log_titles = logging;
            db.recover(chrono::Utc::now().timestamp_millis());
            observe("recover", json!([logging]))
        } else {
            plugin.handle_event(Event::FocusClosed);
            observe("close", json!([]))
        };
        assert_eq!(result, (false, !disable && restart.unwrap_or(true), true));
    }
}

// A normal event must not leave the database half-closed on either
// statement failure. Reopen recovery from the durable state, not the UI.
fn close_then_recover(name: &str, failure: Option<&str>) {
    let state = Arc::new(std::sync::Mutex::new(State::new(true, true, 300, 30)));
    let db = Persist::open_at(std::path::Path::new(":memory:"), state.clone());
    let (notifier, _rx) = waft_plugin::EntityNotifier::new_pair();
    let mut trace = trace::Trace::new(name);
    let mut observe = |action| {
        let guard = db.conn.lock_or_recover();
        let (current, archived): (bool, u32) = guard
            .as_ref()
            .expect("db")
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM current), COUNT(*) FROM intervals",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read interval counts");
        trace.record(
            action,
            json!([]),
            json!({"current": current, "archived": archived}),
        );
        (current, archived)
    };
    let window = WindowRef {
        id: "one".into(),
        app_id: "editor".into(),
        title: "fixture".into(),
        workspace_id: None,
        project: None,
    };
    crate::process_event(&state, &db, &notifier, Event::FocusChanged { window });
    assert_eq!(observe("init"), (true, 0));
    if let Some(statement) = failure {
        let sql = format!(
            "CREATE TEMP TRIGGER fail_close BEFORE {statement}
            BEGIN SELECT RAISE(ABORT, 'fixture interruption'); END;"
        );
        db.conn
            .lock_or_recover()
            .as_ref()
            .expect("db")
            .execute_batch(&sql)
            .expect("inject failure");
    }
    crate::process_event(&state, &db, &notifier, Event::FocusClosed);
    let after = if failure.is_some() {
        db.conn
            .lock_or_recover()
            .as_ref()
            .expect("db")
            .execute_batch("DROP TRIGGER fail_close")
            .expect("restore writes");
        observe("interrupted")
    } else {
        observe("close")
    };
    db.recover(chrono::Utc::now().timestamp_millis());
    assert_eq!(observe("recover"), (false, 1));
    assert_eq!(
        after,
        if failure.is_some() {
            (true, 0)
        } else {
            (false, 1)
        }
    );
}

#[test]
fn recover_after_failed_history_insert() {
    close_then_recover("interval_recovery_insert", Some("INSERT ON intervals"));
}

#[test]
fn recover_after_failed_mirror_clear() {
    close_then_recover("interval_recovery_delete", Some("DELETE ON current"));
}

#[test]
fn successful_close_survives_recovery() {
    close_then_recover("interval_recovery_close", None);
}

fn recovery(name: &str, interrupt: bool) {
    let conn = open(std::path::Path::new(":memory:")).expect("memory database");
    let current = CurrentRow {
        kind: IntervalKind::Active,
        category: "work".into(),
        app_id: Some("fixture".into()),
        title: None,
        window_id: Some("one".into()),
        workspace_id: None,
        project: None,
        start_ms: 1000,
    };
    write_current(&conn, Some(&current)).expect("seed mirror");
    let mut trace = trace::Trace::new(name);
    let mut observe = |action: &str| {
        let (current, archived): (bool, u32) = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM current), COUNT(*) FROM intervals",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read interval counts");
        trace.record(
            action,
            json!([]),
            json!({"current": current, "archived": archived}),
        );
        (current, archived)
    };
    assert_eq!(observe("init"), (true, 0));
    if interrupt {
        // Fail between archival and mirror cleanup, then simulate another startup.
        conn.execute_batch(
            "CREATE TEMP TRIGGER fail_clear BEFORE DELETE ON current
            BEGIN SELECT RAISE(ABORT, 'fixture interruption'); END;",
        )
        .expect("inject failure");
        let err = recover_current(&conn, 2000, true).expect_err("cleanup should fail");
        assert!(err.to_string().contains("fixture interruption"));
        assert_eq!(observe("interrupted"), (true, 0));
        conn.execute_batch("DROP TRIGGER fail_clear")
            .expect("restore writes");
    }
    for _ in 0..2 {
        recover_current(&conn, 3000, true).expect("recover");
        assert_eq!(observe("recover"), (false, 1));
    }
}

#[test]
fn retry_after_interrupted_recovery_archives_once() {
    recovery("interval_recovery_retry", true);
}

#[test]
fn repeated_recovery_is_a_noop() {
    recovery("interval_recovery_normal", false);
}

fn daily(name: &str, before_midnight: bool, working: bool) {
    let midnight = Local
        .with_ymd_and_hms(2025, 1, 15, 0, 0, 0)
        .single()
        .expect("midnight")
        .timestamp_millis();
    let now = midnight + 5_000;
    let start = if before_midnight {
        midnight - 60_000
    } else {
        midnight
    };
    let mut s = State::new(true, true, 300, 30);
    s.work_apps.push("editor".into());
    let state = Arc::new(std::sync::Mutex::new(s));
    let db = Persist::open_at(std::path::Path::new(":memory:"), state.clone());
    let mut trace = trace::Trace::new(name);
    let measure = || {
        json!({
            "active": db.today_active_seconds(now),
            "work": db.today_work_seconds(now),
            "open": matches!(state.lock_or_recover().phase, Phase::Active(_)),
        })
    };
    trace.record("init", json!([]), measure());
    let window = WindowRef {
        id: "one".into(),
        app_id: if working { "editor" } else { "game" }.into(),
        title: "fixture".into(),
        workspace_id: None,
        project: None,
    };
    assert!(
        apply(
            &mut state.lock_or_recover(),
            Event::FocusChanged { window },
            start
        )
        .is_none()
    );
    let open = measure();
    trace.record("begin", json!([before_midnight, working]), open.clone());
    let row = apply(&mut state.lock_or_recover(), Event::FocusClosed, now).expect("closed session");
    db.insert_interval(&row);
    let closed = measure();
    trace.record("finish", json!([]), closed.clone());
    for totals in [closed, open] {
        assert_eq!(totals["active"], 5);
        assert_eq!(totals["work"], if working { 5 } else { 0 });
    }
}

#[test]
fn work_session_across_midnight() {
    daily("day_totals_work", true, true);
}
#[test]
fn nonwork_session_across_midnight() {
    daily("day_totals_other", true, false);
}
#[test]
fn sessions_starting_at_midnight() {
    daily("day_totals_boundary_work", false, true);
    daily("day_totals_boundary_other", false, false);
}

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
