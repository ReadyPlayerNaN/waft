use super::*;
use rusqlite::Connection;
use serde_json::json;
#[path = "../../../../spec/trace.rs"]
mod trace;
#[path = "../../../../spec/zone.rs"]
mod zone;

fn day(name: &str, zone: &str, utc: &str) {
    zone::under(zone, || {
        let mut trace = trace::Trace::new(name);
        trace.record("init", json!([]), json!({"measured":false,"correct":true}));
        let boundary = chrono::DateTime::parse_from_rfc3339(utc)
            .expect("parse UTC fixture boundary")
            .timestamp_millis();
        let today = local_date_from_ms(boundary);
        let yesterday = local_date_from_ms(boundary - 1);
        assert_ne!(today, yesterday);
        let f = Fixture::new("calendar_fixture");
        f.writer
            .execute(
                "UPDATE intervals SET start_ms=?1,end_ms=?2 WHERE id=1",
                [boundary - 5000, boundary + 7000],
            )
            .expect("seed interval crossing midnight");
        f.writer
            .execute(
                "UPDATE intervals SET start_ms=?1,end_ms=?2 WHERE id=2",
                [boundary, boundary + 1000],
            )
            .expect("seed interval starting at midnight");
        let load = |date| load_range_at(&f.path, Some(date), Some(date), &[], &ProjectFilter::Any);
        let previous = load(yesterday);
        let current = load(today);
        let all = load_range_at(&f.path, None, None, &[], &ProjectFilter::Any);
        let report: Vec<_> = project_report_rows(&all.intervals)
            .into_iter()
            .map(|r| (r.date, r.duration_ms))
            .collect();
        let removed = delete_range_at(&f.path, Some(today), Some(today))
            .expect("delete today's fixture intervals");
        let correct = previous.active_other_ms == 12000
            && previous.interval_count() == 1
            && current.interval_count() == 1
            && current.idle_ms == 1000
            && report == [(yesterday, 5000), (today, 7000)]
            && removed == 1
            && fetch_full_at(&f.path, &[1]).len() == 1;
        trace.record(
            "measure",
            json!([]),
            json!({"measured":true,"correct":correct}),
        );
        assert!(
            correct,
            "before={previous:?} current={current:?} report={report:?} removed={removed}"
        );
    });
}
#[test]
fn fractional_offset_midnight() {
    day("civil_day_offset", "Asia/Kathmandu", "2024-06-01T18:15:00Z");
}
#[test]
fn skipped_midnight() {
    day("civil_day_gap", "America/Santiago", "2024-09-08T04:00:00Z");
}
#[test]
fn repeated_midnight() {
    day("civil_day_fold", "America/Havana", "2024-11-03T04:00:00Z");
}

struct Fixture {
    path: PathBuf,
    writer: Connection,
    trace: trace::Trace,
}
impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("waft-{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).expect("create activity fixture directory");
        let path = dir.join("activity.db");
        let writer = Connection::open(&path).expect("open activity fixture database");
        writer.execute_batch("PRAGMA journal_mode=WAL;
        CREATE TABLE intervals(id INTEGER PRIMARY KEY AUTOINCREMENT,kind TEXT,app_id TEXT,title TEXT,window_id TEXT,workspace_id INTEGER,start_ms INTEGER,end_ms INTEGER,category TEXT DEFAULT 'other',project TEXT,note TEXT,group_id INTEGER);
        CREATE TABLE current(id INTEGER PRIMARY KEY,start_ms INTEGER);
        INSERT INTO current VALUES(1,13000);
        INSERT INTO intervals(kind,app_id,start_ms,end_ms,project,note) VALUES('active','editor',1000,9000,'alpha','first'),('idle',NULL,9000,12000,NULL,NULL);").expect("seed activity fixture database");
        ensure_tag_tables(&writer).expect("create fixture tag tables");
        let mut f = Self {
            path,
            writer,
            trace: trace::Trace::new(name),
        };
        f.observe("init", false, true);
        f
    }
    fn observe(&mut self, step: &str, accepted: bool, coherent: bool) {
        let present: bool = self
            .writer
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM intervals WHERE id=1)",
                [],
                |r| r.get(0),
            )
            .expect("check for fixture interval");
        self.trace.record(
            step,
            json!([]),
            json!({"present":present,"accepted":accepted,"coherent":coherent}),
        );
        assert_eq!(
            (present, accepted, coherent),
            (
                !matches!(step, "remove") && (step != "edit" || present),
                matches!(step, "restore") || (step == "edit" && present),
                true
            )
        );
    }
    fn prune(&mut self) {
        assert_eq!(
            self.writer
                .execute("DELETE FROM intervals WHERE id=1", [])
                .expect("prune fixture interval"),
            1
        );
        self.observe("remove", false, true);
    }
    fn tag(&self) {
        assert_eq!(
            set_tags_many_at(&self.path, &[1], &["client".into()]).expect("tag fixture interval"),
            1
        );
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(self.path.parent().expect("fixture database directory"))
            .expect("remove isolated database");
    }
}
#[test]
fn writer_commit_becomes_visible_after_wal_snapshot() {
    let mut f = Fixture::new("viewer_edit_wal");
    f.writer
        .execute_batch(
            "BEGIN IMMEDIATE; INSERT INTO intervals(kind,start_ms,end_ms) VALUES('active',13000,18000);",
        )
        .expect("begin uncommitted activity write");
    let load = || load_range_at(&f.path, None, None, &[], &ProjectFilter::Any);
    let before = load();
    f.writer
        .execute_batch("COMMIT")
        .expect("commit activity write");
    let after = load();
    f.observe(
        "edit",
        after.interval_count() == 3,
        before.interval_count() == 2
            && before.active_other_ms == 8000
            && after.active_other_ms == 13000,
    );
}
#[test]
fn stale_editor_cannot_report_success() {
    let mut f = Fixture::new("viewer_edit_missing");
    f.prune();
    let note = set_note_at(&f.path, 1, Some("late"));
    let category = set_category_at(&f.path, 1, "work");
    f.observe("edit", note.is_ok() || category.is_ok(), true);
}
#[test]
fn tagging_pruned_selection_counts_only_live_rows() {
    let mut f = Fixture::new("viewer_edit_tags");
    f.prune();
    let count =
        set_tags_many_at(&f.path, &[1, 2], &["audit".into()]).expect("tag remaining interval");
    f.observe(
        "edit",
        count > 1,
        tags_for_interval_at(&f.path, 1).is_empty()
            && count == 1
            && tags_for_interval_at(&f.path, 2) == ["audit"],
    );
}
#[test]
fn grouping_stale_selection_never_creates_singleton() {
    let mut f = Fixture::new("viewer_edit_group");
    f.prune();
    let result = group_intervals_at(&f.path, &[1, 2]);
    f.observe(
        "edit",
        result.is_ok(),
        fetch_full_at(&f.path, &[2])[0].group_id.is_none(),
    );
}
#[test]
fn failed_range_clear_rolls_back_history() {
    let mut f = Fixture::new("viewer_edit_range");
    f.writer
        .execute_batch(
            "CREATE TRIGGER interrupted BEFORE DELETE ON current BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
        )
        .expect("install trigger that aborts deletion");
    let result = delete_range_at(&f.path, None, None);
    f.observe(
        "rollback",
        result.is_ok(),
        fetch_full_at(&f.path, &[1, 2]).len() == 2,
    );
}
#[test]
fn deletion_cleans_tag_links_and_preserves_dictionary() {
    let mut f = Fixture::new("viewer_edit_delete");
    f.tag();
    assert_eq!(
        delete_many_at(&f.path, &[1]).expect("delete tagged interval"),
        1
    );
    let clean: bool = f.writer
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM interval_tags) AND EXISTS(SELECT 1 FROM tags WHERE name='client')",
            [],
            |r| r.get(0),
        )
        .expect("check tag links and dictionary after deletion");
    f.observe("remove", false, clean);
}
#[test]
fn split_preserves_project_time_and_tag_but_not_note() {
    let mut f = Fixture::new("viewer_edit_split");
    f.tag();
    let second = split_interval_at(&f.path, 1, 3000).expect("split tagged interval");
    let rows = fetch_full_at(&f.path, &[1, second]);
    let consistent = rows.len() == 2
        && rows[0].end_ms == 3000
        && rows[1].start_ms == 3000
        && rows[1].end_ms == 9000
        && rows[0].note.as_deref() == Some("first")
        && rows[1].note.is_none()
        && rows
            .iter()
            .all(|r| r.project.as_deref() == Some("alpha") && r.tags == ["client"]);
    f.observe("edit", true, consistent);
}
#[test]
fn undo_retains_intervening_recording() {
    let mut f = Fixture::new("viewer_edit_undo");
    f.tag();
    let saved = fetch_full_at(&f.path, &[1]);
    assert!(delete_interval_at(&f.path, 1).expect("delete saved interval"));
    f.observe("remove", false, true);
    f.writer
        .execute_batch("INSERT INTO intervals(kind,start_ms,end_ms) VALUES('active',13000,15000);")
        .expect("write intervening recording");
    let restored = restore_full_at(&f.path, &saved).expect("restore saved interval");
    let rows = fetch_full_at(&f.path, &[1, 2, 3]);
    f.observe(
        "restore",
        restored == 1,
        rows.len() == 3
            && rows[0].tags == ["client"]
            && rows[0].project.as_deref() == Some("alpha")
            && rows[2].start_ms == 13000,
    );
}
