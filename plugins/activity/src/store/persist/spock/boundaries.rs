use super::*;
#[path = "../../../../../../spec/zone.rs"]
mod zone;

#[test]
fn daily_totals_start_at_first_real_instant() {
    totals("America/Santiago", "civil_day_daemon_gap", 9, 8);
}

#[test]
fn daily_totals_include_first_repeated_hour() {
    totals("America/Havana", "civil_day_daemon_fold", 11, 3);
}

fn totals(zone: &str, name: &str, month: u32, day: u32) {
    zone::under(zone, || {
        let db = fixture(true);
        let mut trace = trace::Trace::new(name);
        trace.record("init", json!([]), json!({"measured":false,"correct":true}));
        let boundary = chrono::Utc
            .with_ymd_and_hms(2024, month, day, 4, 0, 0)
            .single()
            .expect("valid UTC boundary")
            .timestamp_millis();
        crate::process_at(&db.state, &db, focus(), boundary - 5000);
        let open = db.today_active_seconds(boundary + 7000);
        crate::process_at(&db.state, &db, Event::FocusClosed, boundary + 7000);
        let closed = db.today_active_seconds(boundary + 9000);
        trace.record(
            "measure",
            json!([]),
            json!({"measured":true,"correct":(open,closed)==(7,7)}),
        );
        assert_eq!((open, closed), (7, 7));
    });
}

fn fixture(enabled: bool) -> Persist {
    Persist::open_at(
        std::path::Path::new(":memory:"),
        Arc::new(std::sync::Mutex::new(State::new(enabled, true, 300, 30))),
    )
}
fn focus() -> Event {
    Event::FocusChanged {
        window: WindowRef {
            id: "1".into(),
            app_id: "editor".into(),
            title: "fixture".into(),
            workspace_id: None,
            project: None,
        },
    }
}
fn span(name: &str, event: Event, kind: &str, exit: Event, successor: Option<&str>) {
    let db = fixture(true);
    let mut trace = trace::Trace::new(name);
    let mut observe = |step, args, open: Option<(&str, i64)>, closed: bool| {
        let conn = db.conn.lock_or_recover();
        let c = conn.as_ref().expect("open fixture database");
        let current: Option<(String, i64)> = c
            .query_row("SELECT kind,start_ms FROM current", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .expect("read current interval");
        let history: Vec<(String, i64, i64)> = c
            .prepare("SELECT kind,start_ms,end_ms FROM intervals")
            .expect("prepare history query")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("query history")
            .collect::<rusqlite::Result<_>>()
            .expect("decode history rows");
        let exact = current.as_ref().map(|(k, t)| (k.as_str(), *t)) == open
            && history
                == if closed {
                    vec![(kind.to_owned(), 10000, 27000)]
                } else {
                    vec![]
                };
        trace.record(
            step,
            args,
            json!({"mirrored":current.is_some(),"archived":!history.is_empty(),"exact":exact}),
        );
        (exact, current, history)
    };
    assert!(observe("init", json!([]), None, false).0);
    crate::process_at(&db.state, &db, event, 10000);
    let first = observe("enter", json!([]), Some((kind, 10000)), false);
    db.state.lock_or_recover().idle_threshold_s = 60;
    db.sync_current();
    let second = observe("flush", json!([]), Some((kind, 10000)), false);
    crate::process_at(&db.state, &db, exit, 27000);
    if name == "phase_span_locked" || name == "phase_span_active" {
        crate::process_at(&db.state, &db, Event::Wake, 99000);
    }
    let last = observe(
        "close",
        json!([successor.is_some()]),
        successor.map(|k| (k, 27000)),
        true,
    );
    assert!(
        first.0 && second.0 && last.0,
        "{first:?} -> {second:?} -> {last:?}"
    );
}
#[test]
fn idle_resume() {
    span(
        "phase_span_resume",
        Event::Idled,
        "idle",
        Event::Resumed,
        None,
    );
}
#[test]
fn lock_unlock() {
    span(
        "phase_span_unlock",
        Event::Locked,
        "locked",
        Event::Unlocked,
        None,
    );
}
#[test]
fn lock_takes_over_idle() {
    span(
        "phase_span_override",
        Event::Idled,
        "idle",
        Event::Locked,
        Some("locked"),
    );
}
#[test]
fn suspend_locked() {
    span(
        "phase_span_locked",
        Event::Locked,
        "locked",
        Event::Sleep,
        None,
    );
}
#[test]
fn suspend_active() {
    span("phase_span_active", focus(), "active", Event::Sleep, None);
}

fn policy(name: &str) -> trace::Trace {
    let mut trace = trace::Trace::new(name);
    trace.record("init", json!([]), json!({"protected":true,"expired":false}));
    trace
}
fn check(trace: &mut trace::Trace, db: &Persist, query: &str) {
    let (protected, expired): (bool, bool) = db
        .conn
        .lock_or_recover()
        .as_ref()
        .expect("open fixture database")
        .query_row(query, [], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("read recording policy results");
    trace.record(
        "enforce",
        json!([]),
        json!({"protected":protected,"expired":expired}),
    );
    assert!(protected && !expired);
}
#[test]
fn disabled_startup_hint_does_not_create_history() {
    let db = fixture(false);
    let mut trace = policy("record_policy_disabled");
    db.state.lock_or_recover().phase = Phase::Locked;
    db.sync_current();
    db.recover(40000);
    check(
        &mut trace,
        &db,
        "SELECT NOT EXISTS(SELECT 1 FROM intervals) AND NOT EXISTS(SELECT 1 FROM current),0",
    );
}
#[test]
fn title_opt_out_preserves_archive() {
    let db = fixture(true);
    let mut trace = policy("record_policy_titles");
    for (time, event) in [(1000, focus()), (5000, Event::FocusClosed), (7000, focus())] {
        crate::process_at(&db.state, &db, event, time);
    }
    db.state.lock_or_recover().log_titles = false;
    db.sync_current();
    db.recover(10000);
    check(
        &mut trace,
        &db,
        "SELECT count(*)=2 AND sum(title IS NULL AND start_ms=7000)=1 AND sum(title='fixture' AND start_ms=1000)=1,0 FROM intervals",
    );
}
#[test]
fn retention_cutoff_and_crossing_interval() {
    let db = fixture(true);
    let mut trace = policy("record_policy_retention");
    db.conn
        .lock_or_recover()
        .as_ref()
        .expect("open fixture database")
        .execute_batch(
            "INSERT INTO intervals(kind,start_ms,end_ms) VALUES ('idle',1,99),('locked',2,100),('active',3,101);",
        )
        .expect("seed retention intervals");
    trace.record("age", json!([]), json!({"protected":true,"expired":true}));
    assert_eq!(db.prune(1, 86400100), 1);
    check(
        &mut trace,
        &db,
        "SELECT count(*)=2 AND min(end_ms)=100, sum(end_ms<100) FROM intervals",
    );
}
