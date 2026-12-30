//! SQLite persistence for the activity log.
//!
//! Layout: `~/.local/state/waft/activity.db` with two tables:
//! - `intervals`: finished records (`kind`, app metadata, start/end ms)
//! - `current`:  the single in-progress interval, refreshed periodically,
//!   closed at boot when stale (crash recovery)
//!
//! Schema notes for external consumers (timesheet tools):
//! - timestamps are wall-clock epoch milliseconds
//! - `kind` is one of `active`, `idle`, `locked`
//! - `app_id` / `title` / `window_id` / `workspace_id` are NULL except for
//!   `active` intervals
//! - time not covered by any interval (gaps) is unspecified downtime

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::{Datelike, Local, TimeZone};
use rusqlite::{Connection, OptionalExtension};
use waft_plugin::StateLocker;

use super::state::{ActiveSession, Interval, IntervalKind, Phase, State};

/// Database file location (`~/.local/state/waft/activity.db`).
pub fn db_path() -> Option<PathBuf> {
    dirs::state_dir().map(|d| d.join("waft").join("activity.db"))
}

/// A row in the `current` table: the in-progress interval.
#[derive(Debug, Clone, PartialEq)]
pub struct CurrentRow {
    pub kind: IntervalKind,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub window_id: Option<String>,
    pub workspace_id: Option<u64>,
    pub project: Option<String>,
    pub start_ms: i64,
    pub category: String,
}

fn kind_str(kind: IntervalKind) -> &'static str {
    kind.as_str()
}

fn parse_kind(raw: &str) -> Option<IntervalKind> {
    match raw {
        "active" => Some(IntervalKind::Active),
        "idle" => Some(IntervalKind::Idle),
        "locked" => Some(IntervalKind::Locked),
        _ => None,
    }
}

fn open(path: &std::path::Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         CREATE TABLE IF NOT EXISTS intervals (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             kind TEXT NOT NULL,
             app_id TEXT,
             title TEXT,
             window_id TEXT,
             workspace_id INTEGER,
             start_ms INTEGER NOT NULL,
             end_ms INTEGER NOT NULL,
             category TEXT NOT NULL DEFAULT 'other',
             project TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_intervals_start ON intervals(start_ms);
         CREATE INDEX IF NOT EXISTS idx_intervals_end ON intervals(end_ms);
         CREATE TABLE IF NOT EXISTS current (
             id INTEGER PRIMARY KEY CHECK (id = 1),
             kind TEXT NOT NULL,
             app_id TEXT,
             title TEXT,
             window_id TEXT,
             workspace_id INTEGER,
             start_ms INTEGER NOT NULL,
             category TEXT NOT NULL DEFAULT 'other',
             project TEXT
         );",
    )?;
    migrate(&conn)?;
    Ok(conn)
}

/// Add columns introduced after the first release. Idempotent.
fn migrate(conn: &Connection) -> Result<()> {
    for table in ["intervals", "current"] {
        let has_category: bool = conn
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name == "category");
        if !has_category {
            conn.execute(
                &format!("ALTER TABLE {table} ADD COLUMN category TEXT NOT NULL DEFAULT 'other'"),
                [],
            )?;
            log::info!("[activity/persist] added category column to {table}");
        }
    }
    // Project container attribution (waft project containers); `NULL`
    // means the window was not launched inside a project.
    for table in ["intervals", "current"] {
        let has_project: bool = conn
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name == "project");
        if !has_project {
            conn.execute(&format!("ALTER TABLE {table} ADD COLUMN project TEXT"), [])?;
            log::info!("[activity/persist] added project column to {table}");
        }
    }
    // Notes are viewer-authored free text; the plugin never reads them but
    // keeps the column present so viewer writes never need a schema change
    // on an untouched database.
    let has_note: bool = conn
        .prepare("PRAGMA table_info(intervals)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(Result::ok)
        .any(|name| name == "note");
    if !has_note {
        conn.execute("ALTER TABLE intervals ADD COLUMN note TEXT", [])?;
        log::info!("[activity/persist] added note column to intervals");
    }
    let has_group: bool = conn
        .prepare("PRAGMA table_info(intervals)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(Result::ok)
        .any(|name| name == "group_id");
    if !has_group {
        conn.execute("ALTER TABLE intervals ADD COLUMN group_id INTEGER", [])?;
        log::info!("[activity/persist] added group_id column to intervals");
    }
    // Tag tables are viewer-authored too (the activity viewer attaches
    // reusable labels to intervals); the plugin never reads them. Created
    // here so viewer writes work on untouched databases, mirroring the
    // note column above.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS tags (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             name TEXT NOT NULL UNIQUE
         );
         CREATE TABLE IF NOT EXISTS interval_tags (
             interval_id INTEGER NOT NULL,
             tag_id INTEGER NOT NULL,
             PRIMARY KEY (interval_id, tag_id)
         );",
    )?;
    Ok(())
}

/// Classify an interval: active sessions of work apps are `work`,
/// everything else (including idle and lock periods) is `other`.
fn classify(kind: IntervalKind, app_id: Option<&str>, work_apps: &[String]) -> &'static str {
    match kind {
        IntervalKind::Active => {
            let on_list = app_id
                .map(|app| work_apps.iter().any(|w| w == app))
                .unwrap_or(false);
            if on_list { "work" } else { "other" }
        }
        _ => "other",
    }
}

/// Persistence handle. Disabled when the DB is unavailable - tracking must
/// never die over storage. Cheap to clone (Arcs inside).
#[derive(Clone)]
pub struct Persist {
    conn: Arc<std::sync::Mutex<Option<Connection>>>,
    state: Arc<std::sync::Mutex<State>>,
    // Phase::Idle and Phase::Locked carry no timestamp. Serialize their
    // observed start with transitions and flushes across all handle clones.
    away_since: Arc<std::sync::Mutex<Option<i64>>>,
}

impl Persist {
    /// Open the database at the default location, or run disabled.
    pub fn open(state: Arc<std::sync::Mutex<State>>) -> Self {
        match db_path() {
            Some(path) => Self::open_at(&path, state),
            None => {
                log::warn!("[activity/persist] no state dir, running without persistence");
                Self::disabled(state)
            }
        }
    }

    /// Open (or create) the database at an explicit path. Tests use isolated
    /// locations; `open` is the production entrypoint.
    pub fn open_at(path: &std::path::Path, state: Arc<std::sync::Mutex<State>>) -> Self {
        let conn = open(path)
            .ok()
            .map(Some)
            .unwrap_or_else(|| {
                log::warn!("[activity/persist] database unavailable, running without persistence");
                None
            });
        Self {
            state,
            conn: Arc::new(std::sync::Mutex::new(conn)),
            away_since: Default::default(),
        }
    }

    /// Disabled handle (tests).
    pub fn disabled(state: Arc<std::sync::Mutex<State>>) -> Self {
        Self {
            state,
            conn: Arc::new(std::sync::Mutex::new(None)),
            away_since: Default::default(),
        }
    }

    /// Mirror the in-progress interval into the `current` table. Called
    /// periodically; a crash then loses at most one flush window.
    pub fn sync_current(&self) {
        let mut since = self.away_since.lock_or_recover();
        if let Err(e) = self.commit_phase(None, &mut since, chrono::Utc::now().timestamp_millis()) {
            log::warn!("[activity/persist] sync failed: {e}");
        }
    }

    /// Run one event and its write as a unit relative to other events and
    /// flushes. Never hold the state guard while acquiring the database.
    pub(crate) fn transition(
        &self,
        state: &std::sync::Mutex<State>,
        now_ms: i64,
        change: impl FnOnce(&mut State) -> Option<Interval>,
    ) {
        let mut since = self.away_since.lock_or_recover();
        let closed = {
            let mut guard = state.lock_or_recover();
            let before = away_kind(&guard);
            let closed = change(&mut guard);
            if before == away_kind(&guard) {
                closed
            } else {
                // The public state machine has no clock for these phases.
                // Its threshold estimate is not an observed interval; resume
                // and unlock also return no interval of their own.
                match (before, since.take()) {
                    (Some(kind), Some(start_ms)) => Some(Interval {
                        kind,
                        start_ms,
                        end_ms: now_ms.max(start_ms),
                        app_id: None,
                        title: None,
                        window_id: None,
                        workspace_id: None,
                        project: None,
                    }),
                    _ => closed,
                }
            }
        };
        if let Err(e) = self.commit_phase(closed.as_ref(), &mut since, now_ms) {
            log::warn!("[activity] failed to persist interval transition: {e}");
        } else if let Some(interval) = closed {
            log::info!(
                "[activity] recorded {} interval {} -> {}",
                interval.kind.as_str(), interval.start_ms, interval.end_ms
            );
        }
    }

    fn current_row(&self, since: &mut Option<i64>, now_ms: i64) -> Option<CurrentRow> {
        let guard = self.state.lock_or_recover();
        if !guard.enabled {
            return None;
        }
        match &guard.phase {
            Phase::Active(a) => Some(current_from_active(a, guard.log_titles, &guard.work_apps)),
            Phase::Idle | Phase::Locked => {
                let kind = if matches!(guard.phase, Phase::Idle) {
                    IntervalKind::Idle
                } else {
                    IntervalKind::Locked
                };
                Some(CurrentRow {
                    kind,
                    category: classify(kind, None, &guard.work_apps).to_string(),
                    app_id: None,
                    title: None,
                    window_id: None,
                    workspace_id: None,
                    project: None,
                    start_ms: *since.get_or_insert(now_ms),
                })
            }
            Phase::None => None,
        }
    }

    /// Commit the outgoing interval and its successor (or no current row)
    /// together. A failed write must leave the previous mirror recoverable.
    fn commit_phase(
        &self,
        closed: Option<&Interval>,
        since: &mut Option<i64>,
        now_ms: i64,
    ) -> Result<()> {
        let conn_guard = self.conn.lock_or_recover();
        let Some(conn) = conn_guard.as_ref() else {
            return Ok(());
        };
        let current = self.current_row(since, now_ms);
        let Some(interval) = closed else {
            return write_current(conn, current.as_ref());
        };
        let tx = conn.unchecked_transaction()?;
        self.write_interval(&tx, interval)?;
        write_current(&tx, current.as_ref())?;
        tx.commit()?;
        Ok(())
    }

    /// On startup: any stale `current` row gets closed at `now_ms` and moved
    /// to `intervals` (crash recovery).
    pub fn recover(&self, now_ms: i64) {
        let conn_guard = self.conn.lock_or_recover();
        let Some(conn) = conn_guard.as_ref() else {
            return;
        };
        let log_titles = self.state.lock_or_recover().log_titles;
        if let Err(e) = recover_current(conn, now_ms, log_titles) {
            log::warn!("[activity/persist] recovery failed: {e}");
        }
    }

    /// Insert a finished interval. The category is resolved at close time
    /// from the current work-app list; changing the list later does not
    /// reclassify history.
    pub fn insert_interval(&self, interval: &Interval) {
        let conn_guard = self.conn.lock_or_recover();
        let Some(conn) = conn_guard.as_ref() else {
            return;
        };
        if let Err(e) = self.write_interval(conn, interval) {
            log::warn!("[activity/persist] insert failed: {e}");
        }
    }

    fn write_interval(&self, conn: &Connection, interval: &Interval) -> Result<()> {
        let (category, title) = {
            let guard = self.state.lock_or_recover();
            let category = classify(interval.kind, interval.app_id.as_deref(), &guard.work_apps);
            let title = interval.title.as_deref().filter(|_| guard.log_titles);
            (category, title)
        };
        conn.execute(
            "INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms, category, project)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                kind_str(interval.kind),
                interval.app_id,
                title,
                interval.window_id,
                interval.workspace_id.map(|w| w as i64),
                interval.start_ms,
                interval.end_ms,
                category,
                interval.project,
            ],
        )?;
        Ok(())
    }

    /// Drop the current-row mirror (interval was closed and inserted).
    pub fn clear_current(&self) {
        let conn_guard = self.conn.lock_or_recover();
        let Some(conn) = conn_guard.as_ref() else {
            return;
        };
        if let Err(e) = conn.execute("DELETE FROM current WHERE id = 1", []) {
            log::warn!("[activity/persist] clear current failed: {e}");
        }
    }

    /// Total recorded `active` seconds for the local calendar day containing
    /// `now_ms`, including the contribution of the still-open interval.
    pub fn today_active_seconds(&self, now_ms: i64) -> u64 {
        self.today_seconds(now_ms, None)
    }

    /// Active time today attributed to work apps (category `work`).
    pub fn today_work_seconds(&self, now_ms: i64) -> u64 {
        self.today_seconds(now_ms, Some("work"))
    }

    /// Active seconds today, clipped to the local day, optionally filtered
    /// by category. `now_ms` caps the still-open interval.
    fn today_seconds(&self, now_ms: i64, category: Option<&str>) -> u64 {
        let Some(day_start) = local_day_start(now_ms) else {
            return 0;
        };
        let conn_guard = self.conn.lock_or_recover();
        let Some(conn) = conn_guard.as_ref() else {
            return 0;
        };
        // Clip each interval to the local day and clamp per-row so a wall
        // clock jump (end < start) cannot deflate the total.
        let closed = match category {
            Some(cat) => conn
                .query_row(
                    "SELECT COALESCE(SUM(MAX(MIN(end_ms, ?2) - MAX(start_ms, ?1), 0)), 0)
                     FROM intervals
                     WHERE kind = 'active' AND end_ms > ?1 AND category = ?3",
                    rusqlite::params![day_start, now_ms, cat],
                    |row| row.get(0),
                )
                .unwrap_or(0),
            None => conn
                .query_row(
                    "SELECT COALESCE(SUM(MAX(MIN(end_ms, ?2) - MAX(start_ms, ?1), 0)), 0)
                     FROM intervals
                     WHERE kind = 'active' AND end_ms > ?1",
                    rusqlite::params![day_start, now_ms],
                    |row| row.get(0),
                )
                .unwrap_or(0),
        };
        drop(conn_guard);

        // Add the open interval's contribution if it matches the category.
        let guard = self.state.lock_or_recover();
        let open = match &guard.phase {
            Phase::Active(a) => {
                let matches = match category {
                    None => true,
                    Some(cat) => classify(IntervalKind::Active, Some(&a.app_id), &guard.work_apps) == cat,
                };
                if matches {
                    // Apply the same midnight boundary as the closed rows.
                    (now_ms - a.start_ms.max(day_start)).max(0)
                } else {
                    0
                }
            }
            _ => 0,
        };
        ((closed + open).max(0) as u64) / 1000
    }

    /// Delete intervals older than the retention window. Returns the number
    /// of removed rows.
    pub fn prune(&self, retention_days: u64, now_ms: i64) -> usize {
        let cutoff = now_ms - (retention_days as i64).saturating_mul(86_400_000);
        let conn_guard = self.conn.lock_or_recover();
        let Some(conn) = conn_guard.as_ref() else {
            return 0;
        };
        let removed = conn
            .execute("DELETE FROM intervals WHERE end_ms < ?1", [cutoff])
            .unwrap_or(0);
        if removed > 0 {
            // Bookkeeping on the viewer-owned tag tables: links of the
            // just-pruned rows would linger forever (the viewer only
            // cleans them on its own tag writes). Best effort - on
            // databases predating the tag tables this is a no-op.
            let _ = conn.execute(
                "DELETE FROM interval_tags WHERE interval_id NOT IN (SELECT id FROM intervals)",
                [],
            );
        }
        removed
    }

    /// Idle flush interval for the periodic task.
    pub fn flush_period(&self) -> Duration {
        Duration::from_secs(30)
    }
}

fn away_kind(state: &State) -> Option<IntervalKind> {
    match state.phase {
        Phase::Idle if state.enabled => Some(IntervalKind::Idle),
        Phase::Locked if state.enabled => Some(IntervalKind::Locked),
        _ => None,
    }
}

fn write_current(conn: &Connection, current: Option<&CurrentRow>) -> Result<()> {
    match current {
        Some(row) => {
            conn.execute(
                "INSERT INTO current (id, kind, app_id, title, window_id, workspace_id, start_ms, category, project)
                 VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                     kind = ?1, app_id = ?2, title = ?3, window_id = ?4,
                     workspace_id = ?5, start_ms = ?6, category = ?7, project = ?8",
                rusqlite::params![
                    kind_str(row.kind),
                    row.app_id,
                    row.title,
                    row.window_id,
                    row.workspace_id.map(|w| w as i64),
                    row.start_ms,
                    row.category,
                    row.project
                ],
            )?;
        }
        None => {
            conn.execute("DELETE FROM current WHERE id = 1", [])?;
        }
    }
    Ok(())
}

fn recover_current(conn: &Connection, now_ms: i64, log_titles: bool) -> Result<()> {
    // Archival and mirror removal must commit together. Otherwise an
    // interrupted recovery can count the same interval on every retry.
    let tx = conn.unchecked_transaction()?;
    let row = tx.query_row(
        "SELECT kind, app_id, title, window_id, workspace_id, start_ms, category, project FROM current WHERE id = 1",
        [],
        |row| {
            Ok(CurrentRow {
                kind: parse_kind(&row.get::<_, String>(0)?).unwrap_or(IntervalKind::Active),
                app_id: row.get(1)?,
                title: row.get(2)?,
                window_id: row.get(3)?,
                workspace_id: row.get::<_, Option<i64>>(4)?.map(|v| v as u64),
                start_ms: row.get(5)?,
                category: row.get(6)?,
                project: row.get(7)?,
            })
        },
    );
    let Some(row) = row.optional()? else {
        return Ok(()); // nothing open
    };
    let end = row.start_ms.max(now_ms);
    tx.execute(
        "INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms, category, project)
         SELECT kind, app_id, CASE WHEN ?2 THEN title END, window_id, workspace_id, start_ms, ?1, category, project FROM current WHERE id = 1",
        rusqlite::params![end, log_titles],
    )?;
    tx.execute("DELETE FROM current WHERE id = 1", [])?;
    tx.commit()?;
    log::info!(
        "[activity/persist] recovered open {} interval from boot",
        row.kind.as_str()
    );
    Ok(())
}

/// Start of the local calendar day containing `now_ms`, in epoch ms.
fn local_day_start(now_ms: i64) -> Option<i64> {
    let start = Local.timestamp_opt(now_ms / 1000, 0).single()?;
    let day = start.date_naive();
    // A midnight repeated by a clock change starts at its first occurrence.
    match Local.with_ymd_and_hms(day.year(), day.month(), day.day(), 0, 0, 0) {
        chrono::LocalResult::Single(dt) => Some(dt.timestamp_millis()),
        chrono::LocalResult::Ambiguous(a, b) => Some(a.min(b).timestamp_millis()),
        chrono::LocalResult::None => None,
    }
}

/// Snapshot of the open active session for the current-row mirror.
pub fn current_from_active(
    a: &ActiveSession,
    log_titles: bool,
    work_apps: &[String],
) -> CurrentRow {
    CurrentRow {
        kind: IntervalKind::Active,
        category: classify(IntervalKind::Active, Some(&a.app_id), work_apps).to_string(),
        app_id: Some(a.app_id.clone()),
        title: log_titles.then(|| a.title.clone()),
        window_id: a.window_id.clone(),
        workspace_id: a.workspace_id,
        project: a.project.clone(),
        start_ms: a.start_ms,
    }
}

#[cfg(test)]
mod spock;

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> (PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!("activity-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join(format!("test-{}.db", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()));
        let conn = open(&path).expect("open");
        (path, conn)
    }

    #[test]
    fn schema_and_crud() {
        let (_dir, conn) = temp_db();
        conn.execute(
            "INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms)
             VALUES ('active', 'ff', 'A', '1', 1, 1000, 5000)",
            [],
        )
        .expect("insert");
        let total: i64 = conn
            .query_row(
                "SELECT end_ms - start_ms FROM intervals WHERE kind = 'active'",
                [],
                |row| row.get(0),
            )
            .expect("query");
        assert_eq!(total, 4000);
    }

    #[test]
    fn today_work_seconds_split() {
        let state = Arc::new(std::sync::Mutex::new(State::new(true, true, 300, 30)));
        let db_path = std::env::temp_dir().join(format!("activity-work-split-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db_path);
        let persist = Persist::open_at(&db_path, state.clone());
        // Evaluate "today" at local noon: a wall-clock lookback of an
        // hour then never crosses the day start, so the test does not
        // flake when it runs shortly after midnight.
        let day_start = local_day_start(chrono::Utc::now().timestamp_millis())
            .expect("local day start");
        let now = day_start + 12 * 3_600_000;
        let insert = |app: &str, _cat: &str, start: i64, end: i64| {
            state.lock_or_recover().work_apps = vec!["work-app".into()];
            persist.insert_interval(&Interval {
                kind: IntervalKind::Active,
                app_id: Some(app.into()),
                title: None,
                window_id: None,
                workspace_id: None,
                project: None,
                start_ms: now - start,
                end_ms: now - end,
            });
        };
        insert("work-app", "work", 3_600_000, 2_400_000); // 20 min work
        insert("other-app", "other", 1_200_000, 600_000); // 10 min other

        let work = persist.today_work_seconds(now);
        let total = persist.today_active_seconds(now);
        assert!(
            (1180..=1220).contains(&work),
            "work seconds ≈ 20 min, got {work}"
        );
        assert!(
            (1780..=1820).contains(&total),
            "total seconds ≈ 30 min, got {total}"
        );
    }

    #[test]
    fn prune_cleans_orphan_tag_links() {
        let state = Arc::new(std::sync::Mutex::new(State::new(true, true, 300, 30)));
        let db_path =
            std::env::temp_dir().join(format!("activity-prune-tags-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db_path);
        let persist = Persist::open_at(&db_path, state);
        let conn = Connection::open(&db_path).expect("reopen");
        conn.execute(
            "INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms)
             VALUES ('active', 'ff', 'A', '1', 1, 0, 100)",
            [],
        )
        .expect("insert old");
        conn.execute(
            "INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms)
             VALUES ('active', 'ff', 'A', '1', 1, 90_000_000, 91_000_000)",
            [],
        )
        .expect("insert new");
        // The viewer tags the old row; pruning must drop the link with it
        // (the viewer itself only cleans on its own tag writes).
        conn.execute_batch(
            "INSERT INTO tags (id, name) VALUES (1, 'audit');
             INSERT INTO interval_tags (interval_id, tag_id) VALUES (1, 1);",
        )
        .expect("tag the old row");

        let removed = persist.prune(1, 100_000_000);
        assert_eq!(removed, 1, "the old row is pruned");
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM interval_tags WHERE interval_id NOT IN \
                 (SELECT id FROM intervals)",
                [],
                |row| row.get(0),
            )
            .expect("orphans");
        assert_eq!(orphans, 0, "prune drops links of pruned rows");
        let defs: i64 = conn
            .query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))
            .expect("tag defs");
        assert_eq!(defs, 1, "the tag definition stays reusable");
        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn migrate_creates_tag_tables() {
        let state = Arc::new(std::sync::Mutex::new(State::new(true, true, 300, 30)));
        let db_path = std::env::temp_dir().join(format!("activity-tags-mig-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db_path);
        let _persist = Persist::open_at(&db_path, state);
        let conn = Connection::open(&db_path).expect("reopen");
        let tags: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
                 AND name IN ('tags', 'interval_tags')",
                [],
                |row| row.get(0),
            )
            .expect("sqlite_master");
        assert_eq!(tags, 2, "tag tables created by migration");
        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn current_upsert_and_recover() {
        let (_dir, conn) = temp_db();
        let row = CurrentRow {
            kind: IntervalKind::Active,
            category: "work".into(),
            app_id: Some("ff".into()),
            title: None,
            window_id: Some("1".into()),
            workspace_id: Some(2),
            project: Some("demo".into()),
            start_ms: 1000,
        };
        write_current(&conn, Some(&row)).expect("upsert");
        write_current(&conn, Some(&row)).expect("upsert again");
        recover_current(&conn, 9000, true).expect("recover");
        let (count, end): (i64, i64) = conn
            .query_row("SELECT COUNT(*), MAX(end_ms) FROM intervals", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .expect("query");
        assert_eq!(count, 1);
        assert_eq!(end, 9000);
        let open: i64 = conn
            .query_row("SELECT COUNT(*) FROM current", [], |r| r.get(0))
            .expect("query");
        assert_eq!(open, 0);
    }

    #[test]
    fn prunes_old_intervals() {
        let (_dir, conn) = temp_db();
        conn.execute(
            "INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms)
             VALUES ('active', 'ff', 'A', '1', 1, 0, 100)",
            [],
        )
        .expect("insert old");
        conn.execute(
            "INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms)
             VALUES ('active', 'ff', 'A', '1', 1, 90_000_000, 91_000_000)",
            [],
        )
        .expect("insert new");
        let removed = conn
            .execute("DELETE FROM intervals WHERE end_ms < ?1", [10_000])
            .expect("prune");
        assert_eq!(removed, 1);
    }
}
