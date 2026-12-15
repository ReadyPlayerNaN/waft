//! Read-only access to the activity log database.
//!
//! The activity daemon owns the database and keeps it in WAL mode, so this
//! viewer reads it while recording continues. Deleting periods opens a
//! separate read-write connection (see `window.rs`). Intervals are
//! attributed to the local day of their `start_ms` (an interval crossing
//! midnight appears in full on its starting day).

use std::path::PathBuf;

use chrono::{Datelike, NaiveDate, TimeZone};

/// Database location (`~/.local/state/waft/activity.db`).
pub fn db_path() -> Option<PathBuf> {
    dirs::state_dir().map(|d| d.join("waft").join("activity.db"))
}

/// One recorded interval as shown in the timeline.
#[derive(Debug, Clone)]
pub struct IntervalRow {
    pub id: i64,
    pub kind: String,
    pub category: String,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub start_ms: i64,
    pub end_ms: i64,
    /// Free-form note authored in the viewer; `None` when absent or when
    /// the database predates the column.
    pub note: Option<String>,
    /// Viewer-authored reusable tags, sorted by name; empty when none or
    /// when the database predates the tag tables.
    pub tags: Vec<String>,
    /// Project container the window ran in (`waft-proj-<name>.slice`);
    /// `None` when unassigned or when the database predates the column.
    pub project: Option<String>,
    /// Viewer-authored group membership (`Seskupit`); rows sharing a
    /// group id form one reversible block. `None` when ungrouped or when
    /// the database predates the column.
    pub group_id: Option<i64>,
}

impl IntervalRow {
    pub fn duration_ms(&self) -> i64 {
        // Clamp at zero: a malformed row must never inflate totals.
        self.end_ms.saturating_sub(self.start_ms).max(0)
    }
}

/// Everything the range view shows for one `[from, to]` selection
/// (`to` inclusive; `None` bounds are unbounded).
#[derive(Debug, Default)]
pub struct RangeData {
    pub intervals: Vec<IntervalRow>,
    /// `(app_id, category, total_ms)` sorted by total descending.
    pub app_totals: Vec<(String, String, i64)>,
    pub active_work_ms: i64,
    pub active_other_ms: i64,
    pub idle_ms: i64,
    pub locked_ms: i64,
    /// False when the database is missing or unreadable.
    pub db_available: bool,
}

impl RangeData {
    pub fn interval_count(&self) -> usize {
        self.intervals.len()
    }
}

/// Local epoch-ms bounds `[start, end)` of one inclusive date range.
fn range_bounds_ms(from: Option<NaiveDate>, to: Option<NaiveDate>) -> (Option<i64>, Option<i64>) {
    let to_ms = |t: chrono::NaiveDateTime| {
        chrono::Local
            .from_local_datetime(&t)
            .single()
            .map(|dt| dt.timestamp_millis())
            .unwrap_or_else(|| t.and_utc().timestamp_millis())
    };
    let lower = from.and_then(|d| d.and_hms_opt(0, 0, 0)).map(to_ms);
    // `to` is inclusive: upper bound is the next day's midnight.
    let upper = to.and_then(|d| d.succ_opt()).and_then(|d| d.and_hms_opt(0, 0, 0)).map(to_ms);
    (lower, upper)
}

/// Load one date range from the default database (unfiltered).
pub fn load_range(from: Option<NaiveDate>, to: Option<NaiveDate>) -> RangeData {
    db_path()
        .filter(|path| path.exists())
        .map(|path| load_range_at(&path, from, to, &[], &ProjectFilter::default()))
        .unwrap_or_default()
}

/// Restriction on the `project` column (F3 viewer agenda).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ProjectFilter {
    /// No restriction.
    #[default]
    Any,
    /// Only unassigned rows (`project IS NULL`).
    Unassigned,
    /// Only rows of the named project container.
    Named(String),
}

/// [`load_range`] restricted to intervals carrying ANY of `tags` (the
/// viewer's tag filter). A database predating the tag tables ignores the
/// filter.
pub fn load_range_filtered(
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    tags: &[String],
    project: &ProjectFilter,
) -> RangeData {
    db_path()
        .filter(|path| path.exists())
        .map(|path| load_range_at(&path, from, to, tags, project))
        .unwrap_or_default()
}

/// [`load_range`] on an explicit database path (tests, export).
pub fn load_range_at(
    path: &std::path::Path,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    tags: &[String],
    project: &ProjectFilter,
) -> RangeData {
    let conn = match rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) {
        Ok(conn) => conn,
        Err(e) => {
            log::warn!("[activity-viewer] cannot open {path:?}: {e}");
            return RangeData::default();
        }
    };

    let (lower, upper) = range_bounds_ms(from, to);
    let mut data = RangeData {
        db_available: true,
        ..RangeData::default()
    };

    // Legacy databases (pre-category daemon) lack the column; older rows
    // are all "other". Same tolerance applies to `note` (viewer-authored).
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(intervals)")
        .and_then(|mut stmt| {
            stmt.query_map([], |row| row.get::<_, String>(1))?
                .collect()
        })
        .unwrap_or_default();
    let category_expr = if columns.iter().any(|name| name == "category") {
        "COALESCE(category, 'other')"
    } else {
        "'other'"
    };
    let has_note = columns.iter().any(|name| name == "note");
    let has_group = columns.iter().any(|name| name == "group_id");
    let has_project = columns.iter().any(|name| name == "project");

    // Tag filter: intervals carrying ANY of the picked tags. Placeholders
    // start at ?3 (?1/?2 are the range bounds); the project filter takes
    // the placeholder after the tags.
    let project_idx = tags.len() + 3;
    let project_clause = match project {
        ProjectFilter::Any => String::new(),
        ProjectFilter::Unassigned => {
            if has_project {
                // Match the read projection: empty strings (old daemons'
                // recording bug) render as unassigned, so the filter must
                // treat them as unassigned too.
                " AND NULLIF(project, '') IS NULL".to_string()
            } else {
                // No column: every row is unassigned, nothing to filter.
                String::new()
            }
        }
        ProjectFilter::Named(_) => {
            if has_project {
                format!(" AND project = ?{project_idx}")
            } else {
                log::warn!("[activity-viewer] project filter ignored: no project column");
                String::new()
            }
        }
    };
    let filter_sql = if tags.is_empty() {
        String::new()
    } else {
        let has_tag_tables = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
                 AND name IN ('tags', 'interval_tags')",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap_or(0)
            == 2;
        if has_tag_tables {
            let placeholders = (0..tags.len())
                .map(|i| format!("?{}", i + 3))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                " AND intervals.id IN (SELECT it.interval_id FROM interval_tags it \
                 JOIN tags t ON t.id = it.tag_id WHERE t.name IN ({placeholders}))"
            )
        } else {
            log::warn!("[activity-viewer] tag filter ignored: no tag tables");
            String::new()
        }
    };

    // Empty strings (a recording bug of old daemons) read as missing:
    // rows render and aggregate like NULL rows.
    let group_expr = if has_group { "group_id" } else { "NULL" };
    let project_expr = if has_project {
        "NULLIF(project, '')"
    } else {
        "NULL"
    };
    let query = match (has_note, has_group) {
        (true, true) => format!(
            "SELECT id, kind, {category_expr}, NULLIF(app_id, ''), NULLIF(title, ''), start_ms, COALESCE(end_ms, start_ms), note, {group_expr}, {project_expr} \
             FROM intervals \
             WHERE (?1 IS NULL OR start_ms >= ?1) \
               AND (?2 IS NULL OR start_ms < ?2) \
             {filter_sql}{project_clause} \
             ORDER BY start_ms"
        ),
        (true, false) => format!(
            "SELECT id, kind, {category_expr}, NULLIF(app_id, ''), NULLIF(title, ''), start_ms, COALESCE(end_ms, start_ms), note, NULL, {project_expr} \
             FROM intervals \
             WHERE (?1 IS NULL OR start_ms >= ?1) \
               AND (?2 IS NULL OR start_ms < ?2) \
             {filter_sql}{project_clause} \
             ORDER BY start_ms"
        ),
        (false, true) => format!(
            "SELECT id, kind, {category_expr}, NULLIF(app_id, ''), NULLIF(title, ''), start_ms, COALESCE(end_ms, start_ms), NULL, {group_expr}, {project_expr} \
             FROM intervals \
             WHERE (?1 IS NULL OR start_ms >= ?1) \
               AND (?2 IS NULL OR start_ms < ?2) \
             {filter_sql}{project_clause} \
             ORDER BY start_ms"
        ),
        (false, false) => format!(
            "SELECT id, kind, {category_expr}, NULLIF(app_id, ''), NULLIF(title, ''), start_ms, COALESCE(end_ms, start_ms), NULL, NULL, {project_expr} \
             FROM intervals \
             WHERE (?1 IS NULL OR start_ms >= ?1) \
               AND (?2 IS NULL OR start_ms < ?2) \
             {filter_sql}{project_clause} \
             ORDER BY start_ms"
        ),
    };
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(lower), Box::new(upper)];
    for tag in tags {
        params.push(Box::new(tag.clone()));
    }
    if let ProjectFilter::Named(name) = project
        && has_project
    {
        params.push(Box::new(name.clone()));
    }
    let result = conn
        .prepare(&query)
        .and_then(|mut stmt| {
            stmt.query_map(rusqlite::params_from_iter(params.iter().map(std::convert::AsRef::as_ref)), |row| {
                Ok(IntervalRow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    category: row.get(2)?,
                    app_id: row.get(3)?,
                    title: row.get(4)?,
                    start_ms: row.get(5)?,
                    end_ms: row.get(6)?,
                    note: row.get(7)?,
                    group_id: row.get(8)?,
                    project: row.get(9)?,
                    // Merged from the tag tables below.
                    tags: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, rusqlite::Error>>()
        });

    match result {
        Ok(intervals) => {
            // Tag links are viewer-authored; on databases predating the
            // tag tables the join fails and rows simply carry no tags.
            let tag_links: Vec<(i64, String)> = conn
                .prepare(
                    "SELECT it.interval_id, t.name \
                     FROM interval_tags it JOIN tags t ON t.id = it.tag_id \
                     ORDER BY t.name",
                )
                .and_then(|mut stmt| {
                    stmt.query_map([], |row| {
                        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<Result<_, _>>()
                })
                .unwrap_or_default();
            let mut tags_by_id: std::collections::HashMap<i64, Vec<String>> =
                std::collections::HashMap::new();
            for (interval_id, name) in tag_links {
                tags_by_id.entry(interval_id).or_default().push(name);
            }
            let intervals: Vec<IntervalRow> = intervals
                .into_iter()
                .map(|mut row| {
                    row.tags = tags_by_id.remove(&row.id).unwrap_or_default();
                    row
                })
                .collect();
            let mut app_ms: std::collections::HashMap<(String, String), i64> =
                std::collections::HashMap::new();
            for row in &intervals {
                match row.kind.as_str() {
                    "active" => {
                        if row.category == "work" {
                            data.active_work_ms += row.duration_ms();
                        } else {
                            data.active_other_ms += row.duration_ms();
                        }
                        if let Some(app) = &row.app_id {
                            *app_ms
                                .entry((app.clone(), row.category.clone()))
                                .or_default() += row.duration_ms();
                        }
                    }
                    "idle" => data.idle_ms += row.duration_ms(),
                    "locked" => data.locked_ms += row.duration_ms(),
                    other => log::warn!("[activity-viewer] unknown interval kind: {other}"),
                }
            }
            let mut totals: Vec<(String, String, i64)> = app_ms
                .into_iter()
                .map(|((app, cat), ms)| (app, cat, ms))
                .collect();
            totals.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
            data.app_totals = totals;
            data.intervals = intervals;
        }
        Err(e) => {
            log::warn!("[activity-viewer] query failed: {e}");
        }
    }

    data
}

/// Delete all intervals whose `start_ms` falls into the inclusive date
/// range. Opens the database read-write; the daemon's own connection keeps
/// working (WAL serializes writers). Returns the number of removed rows.
pub fn delete_range(from: Option<NaiveDate>, to: Option<NaiveDate>) -> Result<usize, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    delete_range_at(&path, from, to)
}

/// `delete_range` against an explicit database path (also used by tests).
pub fn delete_range_at(
    path: &std::path::Path,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
) -> Result<usize, String> {
    let conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    let (lower, upper) = range_bounds_ms(from, to);
    let removed = conn
        .execute(
            "DELETE FROM intervals \
             WHERE (?1 IS NULL OR start_ms >= ?1) \
               AND (?2 IS NULL OR start_ms < ?2)",
            rusqlite::params![lower, upper],
        )
        .map_err(|e| e.to_string())?;
    // The in-progress mirror is stale if the deleted range covers it; the
    // daemon rewrites it on the next flush.
    let _ = conn.execute(
        "DELETE FROM current \
         WHERE (?1 IS NULL OR start_ms >= ?1) \
           AND (?2 IS NULL OR start_ms < ?2)",
        rusqlite::params![lower, upper],
    );
    Ok(removed)
}

/// Delete a single interval by row id. Returns whether a row was removed.
/// Batch delete uses [`delete_many_at`]; this stays for targeted single-row
/// deletions (covered by tests).
#[allow(dead_code)]
pub fn delete_interval_at(path: &std::path::Path, id: i64) -> Result<bool, String> {
    let conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    let removed = conn
        .execute("DELETE FROM intervals WHERE id = ?1", rusqlite::params![id])
        .map_err(|e| e.to_string())?;
    Ok(removed > 0)
}

/// `delete_interval_at` on the default database.
#[allow(dead_code)]
pub fn delete_interval(id: i64) -> Result<bool, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    delete_interval_at(&path, id)
}

/// `set_note_at` on the default database.
#[allow(dead_code)]
pub fn set_note(id: i64, note: Option<&str>) -> Result<(), String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    set_note_at(&path, id, note)
}

/// `set_category_at` on the default database.
pub fn set_category(id: i64, category: &str) -> Result<(), String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    set_category_at(&path, id, category)
}

/// `delete_many_at` on the default database.
pub fn delete_many(ids: &[i64]) -> Result<usize, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    delete_many_at(&path, ids)
}

/// `set_category_many_at` on the default database.
pub fn set_category_many(ids: &[i64], category: &str) -> Result<usize, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    set_category_many_at(&path, ids, category)
}

/// Ensure a TEXT column exists on `intervals` (legacy database support).
fn ensure_text_column(
    conn: &rusqlite::Connection,
    column: &str,
    ddl_suffix: &str,
) -> Result<(), String> {
    let has: bool = conn
        .prepare("PRAGMA table_info(intervals)")
        .and_then(|mut stmt| {
            let names: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<_, _>>()?;
            Ok(names.iter().any(|name| name == column))
        })
        .unwrap_or(false);
    if !has {
        conn.execute(
            &format!("ALTER TABLE intervals ADD COLUMN {column} {ddl_suffix}"),
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Attach or clear a note on a single interval. Adds the `note` column on
/// legacy databases first (additive, same as the daemon migration). Batch
/// note editing uses [`set_note_many_at`]; this stays for targeted
/// single-row edits (covered by tests).
#[allow(dead_code)]
pub fn set_note_at(path: &std::path::Path, id: i64, note: Option<&str>) -> Result<(), String> {
    let conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_text_column(&conn, "note", "TEXT")?;
    conn.execute(
        "UPDATE intervals SET note = ?2 WHERE id = ?1",
        rusqlite::params![id, note],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Reassign the work/other category of a single interval. The daemon only
/// resolves the category when closing an interval, so viewer overrides
/// persist. Adds the `category` column on legacy databases first.
pub fn set_category_at(path: &std::path::Path, id: i64, category: &str) -> Result<(), String> {
    let conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_text_column(&conn, "category", "TEXT NOT NULL DEFAULT 'other'")?;
    conn.execute(
        "UPDATE intervals SET category = ?2 WHERE id = ?1",
        rusqlite::params![id, category],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Delete several intervals by id in one transaction. Returns the count
/// actually removed (ids already gone are skipped).
pub fn delete_many_at(path: &std::path::Path, ids: &[i64]) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut removed = 0;
    {
        let mut stmt = tx
            .prepare("DELETE FROM intervals WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        for id in ids {
            removed += stmt.execute(rusqlite::params![id]).map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(removed)
}

/// Attach or clear one note on several intervals in one transaction
/// (batch note editing). Adds the `note` column on legacy databases first.
pub fn set_note_many_at(
    path: &std::path::Path,
    ids: &[i64],
    note: Option<&str>,
) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_text_column(&conn, "note", "TEXT")?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut updated = 0;
    {
        let mut stmt = tx
            .prepare("UPDATE intervals SET note = ?2 WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        for id in ids {
            updated += stmt
                .execute(rusqlite::params![id, note])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(updated)
}

/// `set_note_many_at` on the default database.
/// Assign a project container to the picked intervals (F3 batch action).
/// `None` clears the assignment. Rows keep every other field.
pub fn set_project_many_at(
    path: &std::path::Path,
    ids: &[i64],
    project: Option<&str>,
) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_text_column(&conn, "project", "TEXT")?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut updated = 0;
    {
        let mut stmt = tx
            .prepare("UPDATE intervals SET project = ?2 WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        for id in ids {
            updated += stmt
                .execute(rusqlite::params![id, project])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(updated)
}

pub fn set_project_many(ids: &[i64], project: Option<&str>) -> Result<usize, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    set_project_many_at(&path, ids, project)
}

/// Distinct project names present in the log (viewer filter/editor lists).
/// Empty strings read as absent (recording bug tolerance).
pub fn distinct_projects_at(path: &std::path::Path) -> Vec<String> {
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return Vec::new();
    };
    let has: bool = conn
        .prepare("PRAGMA table_info(intervals)")
        .and_then(|mut stmt| {
            let names: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<_, _>>()?;
            Ok(names.iter().any(|n| n == "project"))
        })
        .unwrap_or(false);
    if !has {
        return Vec::new();
    }
    conn.prepare("SELECT DISTINCT NULLIF(project, '') FROM intervals                   WHERE project IS NOT NULL ORDER BY project")
        .and_then(|mut stmt| {
            let names: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<_, _>>()?;
            Ok(names)
        })
        .unwrap_or_default()
}

pub fn distinct_projects() -> Vec<String> {
    db_path()
        .map(|path| distinct_projects_at(&path))
        .unwrap_or_default()
}

pub fn set_note_many(ids: &[i64], note: Option<&str>) -> Result<usize, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    set_note_many_at(&path, ids, note)
}

/// Reassign the category of several intervals in one transaction.
pub fn set_category_many_at(
    path: &std::path::Path,
    ids: &[i64],
    category: &str,
) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_text_column(&conn, "category", "TEXT NOT NULL DEFAULT 'other'")?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut updated = 0;
    {
        let mut stmt = tx
            .prepare("UPDATE intervals SET category = ?2 WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        for id in ids {
            updated += stmt
                .execute(rusqlite::params![id, category])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(updated)
}

/// Ensure the viewer-owned tag tables exist. The daemon migration creates
/// them as well; this keeps the viewer working on databases from older
/// daemons (additive `CREATE TABLE IF NOT EXISTS`, never touches daemon
/// columns).
fn ensure_tag_tables(conn: &rusqlite::Connection) -> Result<(), String> {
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
    )
    .map_err(|e| e.to_string())
}

/// All tag names, most used first, then alphabetically. An empty list
/// also results when the database predates the tag tables.
pub fn list_tags() -> Vec<String> {
    let Some(path) = db_path() else {
        return Vec::new();
    };
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT t.name, COUNT(it.interval_id) \
         FROM tags t LEFT JOIN interval_tags it ON it.tag_id = t.id \
         GROUP BY t.id \
         ORDER BY COUNT(it.interval_id) DESC, t.name",
    ) else {
        return Vec::new();
    };
    match stmt.query_map([], |row| row.get::<_, String>(0)) {
        Ok(rows) => rows.flatten().collect(),
        Err(_) => Vec::new(),
    }
}

/// Tag names attached to one interval, sorted. Empty when the interval
/// has none or the database predates the tag tables.
pub fn tags_for_interval(id: i64) -> Vec<String> {
    let Some(path) = db_path() else {
        return Vec::new();
    };
    tags_for_interval_at(&path, id)
}

/// [`tags_for_interval`] on an explicit database path.
pub fn tags_for_interval_at(path: &std::path::Path, id: i64) -> Vec<String> {
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT t.name FROM interval_tags it JOIN tags t ON t.id = it.tag_id \
         WHERE it.interval_id = ?1 \
         ORDER BY t.name",
    ) else {
        return Vec::new();
    };
    match stmt.query_map([id], |row| row.get::<_, String>(0)) {
        Ok(rows) => rows.flatten().collect(),
        Err(_) => Vec::new(),
    }
}

/// Replace the tag set of every given interval with `names` (order
/// ignored, duplicates collapsed by the schema, names trimmed). Missing
/// tags are created once; the UNIQUE constraint on `tags.name` makes them
/// reusable across entries. Links whose interval no longer exists (the
/// daemon prunes intervals without knowing the tag tables) are dropped in
/// the same transaction.
pub fn set_tags_many(ids: &[i64], names: &[String]) -> Result<usize, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    set_tags_many_at(&path, ids, names)
}

/// [`set_tags_many`] on an explicit database path.
pub fn set_tags_many_at(
    path: &std::path::Path,
    ids: &[i64],
    names: &[String],
) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_tag_tables(&conn)?;
    let names: Vec<String> = names
        .iter()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    // Stale links first: deleted intervals leave orphans behind because
    // the daemon prunes by date and never touches these tables.
    tx.execute(
        "DELETE FROM interval_tags WHERE interval_id NOT IN (SELECT id FROM intervals)",
        [],
    )
    .map_err(|e| e.to_string())?;
    // Resolve tag ids, creating the missing ones (INSERT OR IGNORE keeps
    // the UNIQUE name invariant).
    {
        let mut ensure = tx
            .prepare("INSERT OR IGNORE INTO tags (name) VALUES (?1)")
            .map_err(|e| e.to_string())?;
        for name in &names {
            ensure.execute([name]).map_err(|e| e.to_string())?;
        }
    }
    let mut tag_ids: std::collections::HashMap<String, i64> =
        std::collections::HashMap::new();
    {
        let mut select = tx
            .prepare("SELECT id, name FROM tags")
            .map_err(|e| e.to_string())?;
        let rows = select
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for (id, name) in rows.flatten() {
            tag_ids.insert(name, id);
        }
    }
    let mut updated = 0;
    {
        let mut clear = tx
            .prepare("DELETE FROM interval_tags WHERE interval_id = ?1")
            .map_err(|e| e.to_string())?;
        let mut link = tx
            .prepare("INSERT OR IGNORE INTO interval_tags (interval_id, tag_id) VALUES (?1, ?2)")
            .map_err(|e| e.to_string())?;
        for id in ids {
            clear.execute([id]).map_err(|e| e.to_string())?;
            for name in &names {
                if let Some(tag_id) = tag_ids.get(name) {
                    link.execute(rusqlite::params![id, tag_id])
                        .map_err(|e| e.to_string())?;
                }
            }
            updated += 1;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(updated)
}

/// Rename a tag everywhere. Links keep pointing at the tag row, so every
/// entry carrying the tag follows for free. Fails on an empty target
/// name or when another tag already uses it (UNIQUE).
pub fn rename_tag(old: &str, new: &str) -> Result<(), String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    rename_tag_at(&path, old, new)
}

/// [`rename_tag`] on an explicit database path.
pub fn rename_tag_at(path: &std::path::Path, old: &str, new: &str) -> Result<(), String> {
    let new = new.trim();
    if new.is_empty() {
        return Err("tag name is empty".to_string());
    }
    if old == new {
        return Ok(());
    }
    let conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_tag_tables(&conn)?;
    match conn.execute(
        "UPDATE tags SET name = ?2 WHERE name = ?1",
        rusqlite::params![old, new],
    ) {
        Ok(0) => Err(format!("tag '{old}' not found")),
        Ok(_) => Ok(()),
        // UNIQUE constraint on tags.name: the target name already exists.
        Err(e) => Err(e.to_string()),
    }
}

/// Delete a tag and all of its links. The intervals themselves are
/// untouched.
pub fn delete_tag(name: &str) -> Result<(), String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    delete_tag_at(&path, name)
}

/// [`delete_tag`] on an explicit database path.
pub fn delete_tag_at(path: &std::path::Path, name: &str) -> Result<(), String> {
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_tag_tables(&conn)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM interval_tags WHERE tag_id IN (SELECT id FROM tags WHERE name = ?1)",
        [name],
    )
    .map_err(|e| e.to_string())?;
    let removed = tx
        .execute("DELETE FROM tags WHERE name = ?1", [name])
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    if removed == 0 {
        return Err(format!("tag '{name}' not found"));
    }
    Ok(())
}

/// Split one interval at `at_ms` into two: the row keeps `[start, at)`
/// and a new row carries `[at, end)` with the same kind, app, title,
/// window, workspace and category (the note stays on the first half).
/// Both halves share the tag set. Returns the new row id.
pub fn split_interval(id: i64, at_ms: i64) -> Result<i64, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    split_interval_at(&path, id, at_ms)
}

/// [`split_interval`] on an explicit database path.
pub fn split_interval_at(
    path: &std::path::Path,
    id: i64,
    at_ms: i64,
) -> Result<i64, String> {
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    type SplitRow = (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
        i64,
        i64,
    );
    let row: SplitRow = tx
        .query_row(
            "SELECT kind, app_id, title, window_id, workspace_id, category, start_ms, end_ms \
             FROM intervals WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            },
        )
        .map_err(|e| e.to_string())?;
    let (kind, app_id, title, window_id, workspace_id, category, start, end) = row;
    if at_ms <= start || at_ms >= end {
        return Err("split point must lie inside the interval".to_string());
    }
    tx.execute(
        "UPDATE intervals SET end_ms = ?2 WHERE id = ?1",
        rusqlite::params![id, at_ms],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms, category) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![kind, app_id, title, window_id, workspace_id, at_ms, end, category],
    )
    .map_err(|e| e.to_string())?;
    let new_id = tx.last_insert_rowid();
    tx.execute(
        "INSERT OR IGNORE INTO interval_tags (interval_id, tag_id) \
         SELECT ?1, tag_id FROM interval_tags WHERE interval_id = ?2",
        rusqlite::params![new_id, id],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(new_id)
}

/// Complete interval row including columns the timeline does not show,
/// used to snapshot and restore rows across destructive edits (undo).
#[derive(Debug, Clone)]
pub struct FullInterval {
    pub id: i64,
    pub kind: String,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub window_id: Option<String>,
    pub workspace_id: Option<i64>,
    pub start_ms: i64,
    pub end_ms: i64,
    pub note: Option<String>,
    pub category: Option<String>,
    pub group_id: Option<i64>,
    pub project: Option<String>,
    pub tags: Vec<String>,
}

/// Snapshot the given rows in full (undo source). Legacy databases
/// read the missing viewer columns as `None`; unknown ids are skipped.
pub fn fetch_full(ids: &[i64]) -> Vec<FullInterval> {
    let Some(path) = db_path() else {
        return Vec::new();
    };
    fetch_full_at(&path, ids)
}

/// [`fetch_full`] on an explicit database path.
pub fn fetch_full_at(path: &std::path::Path, ids: &[i64]) -> Vec<FullInterval> {
    if ids.is_empty() {
        return Vec::new();
    }
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return Vec::new();
    };
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(intervals)")
        .and_then(|mut stmt| {
            stmt.query_map([], |row| row.get::<_, String>(1))?
                .collect()
        })
        .unwrap_or_default();
    let has = |name: &str| columns.iter().any(|c| c == name);
    let note_expr = if has("note") { "note" } else { "NULL" };
    let category_expr = if has("category") { "category" } else { "NULL" };
    let group_expr = if has("group_id") { "group_id" } else { "NULL" };
    let project_expr = if has("project") { "NULLIF(project, '')" } else { "NULL" };

    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let rows: Vec<FullInterval> = conn
        .prepare(&format!(
            "SELECT id, kind, app_id, title, window_id, workspace_id, start_ms, end_ms, \
             {note_expr}, {category_expr}, {group_expr}, {project_expr} \
             FROM intervals WHERE id IN ({placeholders})"
        ))
        .and_then(|mut stmt| {
            stmt.query_map(rusqlite::params_from_iter(ids.iter()), |row| {
                Ok(FullInterval {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    app_id: row.get(2)?,
                    title: row.get(3)?,
                    window_id: row.get(4)?,
                    workspace_id: row.get(5)?,
                    start_ms: row.get(6)?,
                    end_ms: row.get(7)?,
                    note: row.get(8)?,
                    category: row.get(9)?,
                    group_id: row.get(10)?,
                    project: row.get(11)?,
                    tags: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, rusqlite::Error>>()
        })
        .unwrap_or_default();

    // Tag links (best effort: databases without the tables keep none).
    let mut by_id: std::collections::HashMap<i64, FullInterval> =
        rows.into_iter().map(|row| (row.id, row)).collect();
    if let Ok(mut stmt) = conn.prepare(&format!(
        "SELECT it.interval_id, t.name FROM interval_tags it JOIN tags t ON t.id = it.tag_id \
         WHERE it.interval_id IN ({placeholders})"
    )) {
        let links: Vec<(i64, String)> = stmt
            .query_map(rusqlite::params_from_iter(ids.iter()), |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default();
        for (id, tag) in links {
            if let Some(row) = by_id.get_mut(&id) {
                row.tags.push(tag);
            }
        }
    }
    for row in by_id.values_mut() {
        row.tags.sort();
    }
    let mut out: Vec<FullInterval> = by_id.into_values().collect();
    out.sort_by_key(|row| row.id);
    out
}

/// Restore snapshotted rows with their original ids and tag links.
/// Rows whose id already exists again are skipped (AUTOINCREMENT never
/// reuses ids, so a collision means a newer recording). Returns the
/// restored count.
pub fn restore_full(rows: &[FullInterval]) -> Result<usize, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    restore_full_at(&path, rows)
}

/// [`restore_full`] on an explicit database path.
pub fn restore_full_at(
    path: &std::path::Path,
    rows: &[FullInterval],
) -> Result<usize, String> {
    if rows.is_empty() {
        return Ok(0);
    }
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_text_column(&conn, "note", "TEXT")?;
    ensure_text_column(&conn, "category", "TEXT NOT NULL DEFAULT 'other'")?;
    ensure_text_column(&conn, "project", "TEXT")?;
    ensure_group_column(&conn)?;
    ensure_tag_tables(&conn)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut restored = 0;
    {
        let mut insert = tx
            .prepare(
                "INSERT OR IGNORE INTO intervals \
                 (id, kind, app_id, title, window_id, workspace_id, start_ms, end_ms, note, category, group_id, project) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, COALESCE(?10, 'other'), ?11, ?12)",
            )
            .map_err(|e| e.to_string())?;
        let mut ensure_tag = tx
            .prepare("INSERT OR IGNORE INTO tags (name) VALUES (?1)")
            .map_err(|e| e.to_string())?;
        let mut tag_id = tx
            .prepare("SELECT id FROM tags WHERE name = ?1")
            .map_err(|e| e.to_string())?;
        let mut link = tx
            .prepare("INSERT OR IGNORE INTO interval_tags (interval_id, tag_id) VALUES (?1, ?2)")
            .map_err(|e| e.to_string())?;
        for row in rows {
            let added = insert
                .execute(rusqlite::params![
                    row.id,
                    row.kind,
                    row.app_id,
                    row.title,
                    row.window_id,
                    row.workspace_id,
                    row.start_ms,
                    row.end_ms,
                    row.note,
                    row.category,
                    row.group_id,
                    row.project,
                ])
                .map_err(|e| e.to_string())?;
            if added == 0 {
                continue;
            }
            restored += 1;
            for tag in &row.tags {
                ensure_tag.execute([tag]).map_err(|e| e.to_string())?;
                if let Ok(id) = tag_id.query_row([tag], |r| r.get::<_, i64>(0)) {
                    link.execute(rusqlite::params![row.id, id])
                        .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(restored)
}

/// Move one interval to `[start_ms, end_ms)` (manual time correction).
/// The daemon is not running an interval by that id, so nothing else
/// needs invalidating; overlapping neighbouring rows stay the caller's
/// decision.
pub fn set_interval_times(id: i64, start_ms: i64, end_ms: i64) -> Result<(), String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    set_interval_times_at(&path, id, start_ms, end_ms)
}

/// [`set_interval_times`] on an explicit database path.
pub fn set_interval_times_at(
    path: &std::path::Path,
    id: i64,
    start_ms: i64,
    end_ms: i64,
) -> Result<(), String> {
    if end_ms <= start_ms {
        return Err("end must be after start".to_string());
    }
    let conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    let updated = conn
        .execute(
            "UPDATE intervals SET start_ms = ?2, end_ms = ?3 WHERE id = ?1",
            rusqlite::params![id, start_ms, end_ms],
        )
        .map_err(|e| e.to_string())?;
    if updated == 0 {
        return Err(format!("interval {id} not found"));
    }
    Ok(())
}

/// Put several intervals into one viewer-authored group. Rows keep
/// their own data (nothing is merged); the shared id only marks them as
/// one reversible block the viewer renders and dissolves. Returns the
/// new group id.
pub fn group_intervals(ids: &[i64]) -> Result<i64, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    group_intervals_at(&path, ids)
}

/// [`group_intervals`] on an explicit database path.
pub fn group_intervals_at(path: &std::path::Path, ids: &[i64]) -> Result<i64, String> {
    if ids.len() < 2 {
        return Err("grouping needs at least two intervals".to_string());
    }
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_group_column(&conn)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    // Groups never overlap: every picked row must be ungrouped.
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let already: i64 = tx
        .query_row(
            &format!(
                "SELECT COUNT(*) FROM intervals \
                 WHERE id IN ({placeholders}) AND group_id IS NOT NULL"
            ),
            rusqlite::params_from_iter(ids.iter()),
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if already > 0 {
        return Err("some intervals already belong to a group".to_string());
    }
    let next: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(group_id), 0) + 1 FROM intervals",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    for id in ids {
        tx.execute(
            "UPDATE intervals SET group_id = ?2 WHERE id = ?1",
            rusqlite::params![id, next],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(next)
}

/// Remove the given intervals from their group. Other members of the
/// same group stay grouped.
pub fn ungroup_intervals(ids: &[i64]) -> Result<usize, String> {
    let Some(path) = db_path() else {
        return Err("no state directory".to_string());
    };
    ungroup_intervals_at(&path, ids)
}

/// [`ungroup_intervals`] on an explicit database path.
pub fn ungroup_intervals_at(path: &std::path::Path, ids: &[i64]) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    ensure_group_column(&conn)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut updated = 0;
    {
        let mut stmt = tx
            .prepare("UPDATE intervals SET group_id = NULL WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        for id in ids {
            updated += stmt.execute([id]).map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(updated)
}

/// Add the viewer-owned `group_id` column when missing (same tolerance
/// as `note`; the daemon migration creates it as well).
fn ensure_group_column(conn: &rusqlite::Connection) -> Result<(), String> {
    let has: bool = conn
        .prepare("PRAGMA table_info(intervals)")
        .and_then(|mut stmt| {
            let names: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<_, _>>()?;
            Ok(names.iter().any(|name| name == "group_id"))
        })
        .unwrap_or(false);
    if !has {
        conn.execute("ALTER TABLE intervals ADD COLUMN group_id INTEGER", [])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Localized weekday key suffix (`mon`..`sun`) for the date header.
pub fn weekday_key_suffix(day: NaiveDate) -> &'static str {
    match day.weekday() {
        chrono::Weekday::Mon => "mon",
        chrono::Weekday::Tue => "tue",
        chrono::Weekday::Wed => "wed",
        chrono::Weekday::Thu => "thu",
        chrono::Weekday::Fri => "fri",
        chrono::Weekday::Sat => "sat",
        chrono::Weekday::Sun => "sun",
    }
}


/// Local calendar date for an epoch-millisecond timestamp (viewer-wide
/// day anchoring: the report, groups and the day chips all share this).
pub fn local_date_from_ms(ms: i64) -> NaiveDate {
    let local = chrono::Local.timestamp_millis_opt(ms).single();
    local.unwrap_or_else(chrono::Local::now).date_naive()
}

/// One aggregated day x project cell for the timesheet report (F3).
/// Only `active` intervals count; idle/locked rows never carry projects.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportRow {
    pub date: NaiveDate,
    pub project: Option<String>,
    pub duration_ms: i64,
}

/// Aggregate the shown intervals into sorted (day, project) duration rows.
/// Pure function over already-filtered rows, so the report respects the
/// funnel and project filters exactly like the record list.
/// Timestamp of the next local midnight strictly after `ms` (DST-aware:
/// resolves non-existent/ambiguous midnight via earliest/latest).
fn next_local_midnight_ms(ms: i64) -> Option<i64> {
    let local = chrono::Local.timestamp_millis_opt(ms).single()?;
    let next = local.date_naive().succ_opt()?.and_hms_opt(0, 0, 0)?;
    match chrono::Local.from_local_datetime(&next) {
        chrono::LocalResult::Single(dt) => Some(dt.timestamp_millis()),
        // Ambiguous (fall-back overlap): the first occurrence is midnight.
        chrono::LocalResult::Ambiguous(dt, _) => Some(dt.timestamp_millis()),
        // Non-existent (skipped midnight, rare DST-at-00:00): no split
        // boundary — the caller falls back to the interval end.
        chrono::LocalResult::None => None,
    }
}

pub fn project_report_rows(intervals: &[IntervalRow]) -> Vec<ReportRow> {
    use std::collections::BTreeMap;
    let mut totals: BTreeMap<(NaiveDate, Option<String>), i64> = BTreeMap::new();
    for row in intervals {
        if row.kind != "active" {
            continue;
        }
        // Split at local midnights so a session spanning days counts on
        // each day it actually covers (timesheet accuracy).
        let mut cursor = row.start_ms;
        let end = row.end_ms.max(row.start_ms);
        while cursor < end {
            let date = local_date_from_ms(cursor);
            let midnight = next_local_midnight_ms(cursor).unwrap_or(end);
            let seg_end = end.min(midnight);
            if seg_end <= cursor {
                // Defensive: DST resolution collapsed below the cursor.
                break;
            }
            *totals.entry((date, row.project.clone())).or_insert(0) += seg_end - cursor;
            cursor = seg_end;
        }
    }
    totals
        .into_iter()
        .map(|((date, project), duration_ms)| ReportRow {
            date,
            project,
            duration_ms,
        })
        .collect()
}

/// Timesheet CSV for invoicing: one line per (day, project) with decimal
/// hours. RFC 4180 quoting; empty input yields the header only.
pub fn export_report_csv(rows: &[ReportRow]) -> String {
    let mut out = String::from("date,project,hours\n");
    for row in rows {
        let hours = row.duration_ms as f64 / 3_600_000.0;
        let project = match &row.project {
            Some(name) => name.clone(),
            None => "unassigned".to_string(),
        };
        let date = row.date.format("%Y-%m-%d").to_string();
        let line = format!("{date},{project},{hours:.2}");
        // Fields are generated (date/number/validated project name), but
        // stay defensive: a project named with a comma must still parse.
        let line = if project.contains(',') || project.contains('"') || project.contains('\n') {
            let quoted = format!("\"{}\"", project.replace('"', "\"\""));
            format!("{date},{quoted},{hours:.2}")
        } else {
            line
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// One exported interval (CSV/JSON export of the shown range).
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct ExportedInterval {
    pub start_ms: i64,
    pub end_ms: i64,
    pub kind: String,
    pub category: String,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub note: Option<String>,
    pub tags: Vec<String>,
    pub project: Option<String>,
}

impl ExportedInterval {
    fn from_row(row: &IntervalRow) -> Self {
        Self {
            start_ms: row.start_ms,
            end_ms: row.end_ms,
            kind: row.kind.clone(),
            category: row.category.clone(),
            app_id: row.app_id.clone(),
            title: row.title.clone(),
            note: row.note.clone(),
            tags: row.tags.clone(),
            project: row.project.clone(),
        }
    }
}

/// CSV export of the shown rows (RFC 4180 quoting; tags pipe-joined).
/// Epoch milliseconds stay raw so downstream tools get exact bounds.
pub fn export_csv(intervals: &[IntervalRow]) -> String {
    let mut out = String::from("start_ms,end_ms,kind,category,app_id,title,note,tags,project\n");
    let quote = |field: &str| {
        if field.contains('"') || field.contains(',') || field.contains('\n') {
            format!("\"{}\"", field.replace('"', "\"\""))
        } else {
            field.to_string()
        }
    };
    for row in intervals {
        let exported = ExportedInterval::from_row(row);
        let fields = [
            exported.start_ms.to_string(),
            exported.end_ms.to_string(),
            exported.kind,
            exported.category,
            exported.app_id.unwrap_or_default(),
            exported.title.unwrap_or_default(),
            exported.note.unwrap_or_default(),
            exported.tags.join("|"),
            exported.project.unwrap_or_default(),
        ];
        out.push_str(&fields.iter().map(|f| quote(f)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    out
}

/// JSON export of the shown rows (pretty-printed array).
pub fn export_json(intervals: &[IntervalRow]) -> String {
    let exported: Vec<ExportedInterval> =
        intervals.iter().map(ExportedInterval::from_row).collect();
    serde_json::to_string_pretty(&exported).unwrap_or_else(|_| "[]".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_range_null_end_row_loads_as_zero_length() {
        // One NULL end_ms (manual DB edit, older tooling) must not fail
        // the whole day load — it clamps to a zero-length row.
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-nullend-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id INTEGER,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER
            );
            INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms)
                VALUES ('active', 'ff', 'News', '7', 1, 1000, NULL);",
        )
        .expect("seed");
        let data = load_range_at(&path, None, None, &[], &ProjectFilter::default());
        assert_eq!(data.intervals.len(), 1, "row must load, not fail");
        assert_eq!(data.intervals[0].duration_ms(), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unassigned_filter_matches_empty_string_rows() {
        // The read projection maps '' to NULL (unassigned); the filter
        // must agree or such rows become unreachable and invisible.
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-emptyproj-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id INTEGER,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL,
                project TEXT
            );
            INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms, project)
                VALUES ('active', 'ff', 'A', '1', 1, 1000, 2000, ''),
                       ('active', 'gg', 'B', '2', 1, 3000, 4000, 'demo');",
        )
        .expect("seed");
        let data = load_range_at(
            &path,
            None,
            None,
            &[],
            &ProjectFilter::Unassigned,
        );
        assert_eq!(data.intervals.len(), 1);
        assert_eq!(data.intervals[0].id, 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn fetch_and_restore_survive_a_delete() {
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-undo-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id INTEGER,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL
            );
            INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms)
                VALUES ('active', 'ff', 'News', '7', 1, 1000, 2000);
            INSERT INTO intervals (kind, app_id, title, window_id, workspace_id, start_ms, end_ms)
                VALUES ('idle', NULL, NULL, NULL, NULL, 3000, 4000);
            CREATE TABLE tags (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE);
            CREATE TABLE interval_tags (interval_id INTEGER NOT NULL, tag_id INTEGER NOT NULL, PRIMARY KEY (interval_id, tag_id));
            INSERT INTO tags (id, name) VALUES (1, 'audit');
            INSERT INTO interval_tags (interval_id, tag_id) VALUES (1, 1);",
        )
        .expect("seed");
        conn.execute("ALTER TABLE intervals ADD COLUMN project TEXT", [])
            .expect("project column");
        conn.execute("UPDATE intervals SET project = 'demo' WHERE id = 1", [])
            .expect("project seed");

        let snap = super::fetch_full_at(&path, &[1, 2, 999]);
        assert_eq!(snap.len(), 2, "unknown id 999 skipped");
        assert_eq!(snap[0].tags, vec!["audit"]);
        assert_eq!(snap[0].workspace_id, Some(1));
        assert_eq!(snap[0].project.as_deref(), Some("demo"));

        // Delete both rows and restore them exactly.
        super::delete_many_at(&path, &[1, 2]).expect("delete");
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM intervals", [], |r| r.get(0))
            .expect("left");
        assert_eq!(left, 0);
        let restored = super::restore_full_at(&path, &snap).expect("restore");
        assert_eq!(restored, 2);
        let row = super::fetch_full_at(&path, &[1]).remove(0);
        assert_eq!(row.kind, "active");
        assert_eq!(row.app_id.as_deref(), Some("ff"));
        assert_eq!((row.start_ms, row.end_ms), (1000, 2000));
        assert_eq!(row.tags, vec!["audit"], "links reconnected");
        assert_eq!(
            row.project.as_deref(),
            Some("demo"),
            "project survives delete+restore"
        );
        let orphan_links: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM interval_tags WHERE interval_id NOT IN (SELECT id FROM intervals)",
                [],
                |r| r.get(0),
            )
            .expect("orphans");
        assert_eq!(orphan_links, 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn set_interval_times_moves_the_span() {
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-times-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id TEXT,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL
            );
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 1000, 2000);",
        )
        .expect("seed");

        super::set_interval_times_at(&path, 1, 5000, 9000).expect("move");
        let span: (i64, i64) = conn
            .query_row("SELECT start_ms, end_ms FROM intervals WHERE id = 1", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .expect("span");
        assert_eq!(span, (5000, 9000));

        assert!(
            super::set_interval_times_at(&path, 1, 9000, 9000).is_err(),
            "zero-length span refused"
        );
        assert!(
            super::set_interval_times_at(&path, 99, 1, 2).is_err(),
            "unknown id refused"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn export_csv_quotes_and_json_shapes() {
        let rows = vec![
            IntervalRow {
                id: 1,
                kind: "active".into(),
                category: "work".into(),
                app_id: Some("ff".into()),
                title: Some("News, \"late\" edition".into()),
                start_ms: 1000,
                end_ms: 2000,
                note: Some("line1\nline2".into()),
                tags: vec!["audit".into(), "focus".into()],
                group_id: None,
                project: Some("demo".into()),
            },
            IntervalRow {
                id: 2,
                kind: "idle".into(),
                category: "other".into(),
                app_id: None,
                title: None,
                start_ms: 2000,
                end_ms: 3000,
                note: None,
                tags: Vec::new(),
                group_id: None,
                project: None,
            },
        ];
        let csv = super::export_csv(&rows);
        // The embedded newline inside the quoted note makes .lines()
        // see one extra physical line (RFC 4180 keeps it inside quotes).
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 4, "header + row1 + note line 2 + row2");
        assert!(lines[0].starts_with("start_ms,end_ms,kind,category"));
        // The comma/quote title and the newline note are quoted with
        // doubled inner quotes; tags pipe-join.
        assert!(lines[1].contains("\"News, \"\"late\"\" edition\""));
        assert!(lines[1].contains("\"line1"));
        assert!(lines[2].contains("line2\",audit|focus"), "tags close the quoted record");
        assert!(lines[3].starts_with("2000,3000,idle,other,,,"));

        let json = super::export_json(&rows);
        let parsed: Vec<super::ExportedInterval> = serde_json::from_str(&json).expect("valid json");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].tags, vec!["audit", "focus"]);
        assert!(parsed[1].app_id.is_none());
    }

    #[test]
    fn load_range_at_empty_ids_are_none_and_bounds_filter() {
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-load-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id TEXT,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL
            );
            INSERT INTO intervals (kind, app_id, title, start_ms, end_ms) VALUES ('active', '', '', 1000, 2000);
            INSERT INTO intervals (kind, app_id, title, start_ms, end_ms) VALUES ('idle', NULL, NULL, 3000, 4000);
            INSERT INTO intervals (kind, app_id, title, start_ms, end_ms) VALUES ('active', 'ff', 'News', 95_000_000, 95_000_500);",
        )
        .expect("seed");

        // 1970-01-01 covers the first two rows only.
        let day = NaiveDate::from_ymd_opt(1970, 1, 1).expect("valid date");
        let data = super::load_range_at(&path, Some(day), Some(day), &[], &ProjectFilter::default());
        assert!(data.db_available);
        assert_eq!(data.intervals.len(), 2, "bounds filter applies");
        for row in &data.intervals {
            assert!(row.app_id.is_none(), "empty app_id reads as None");
            assert!(row.title.is_none(), "empty title reads as None");
        }
        assert_eq!(data.idle_ms, 1000, "totals stay per kind");

        // Unbounded range loads all rows; the real app id survives.
        let all = super::load_range_at(&path, None, None, &[], &ProjectFilter::default());
        assert_eq!(all.intervals.len(), 3);
        assert_eq!(all.intervals[2].app_id.as_deref(), Some("ff"));
        assert_eq!(all.active_other_ms, 1500, "both active rows are 'other'");

        // Tag filter: only rows carrying ANY of the picked tags pass.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS tags (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE);
             CREATE TABLE IF NOT EXISTS interval_tags (interval_id INTEGER NOT NULL, tag_id INTEGER NOT NULL, PRIMARY KEY (interval_id, tag_id));
             INSERT INTO tags (id, name) VALUES (1, 'audit');
             INSERT INTO interval_tags (interval_id, tag_id) VALUES (3, 1);",
        )
        .expect("seed tags");
        let tagged = super::load_range_at(&path, None, None, &["audit".into()], &ProjectFilter::default());
        assert_eq!(tagged.intervals.len(), 1, "only the tagged row passes");
        assert_eq!(tagged.intervals[0].id, 3);
        assert_eq!(tagged.active_other_ms, 500, "totals respect the filter");

        // An empty filter is the unfiltered range again.
        let none = super::load_range_at(&path, None, None, &[], &ProjectFilter::default());
        assert_eq!(none.intervals.len(), 3);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn weekday_suffixes() {
        let monday = NaiveDate::from_ymd_opt(2026, 12, 7).expect("valid date");
        assert_eq!(weekday_key_suffix(monday), "mon");
        let sunday = NaiveDate::from_ymd_opt(2026, 12, 13).expect("valid date");
        assert_eq!(weekday_key_suffix(sunday), "sun");
    }

    #[test]
    fn day_bounds_cover_whole_day() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 13).expect("valid date");
        let (lower, upper) = range_bounds_ms(Some(day), Some(day));
        let (lower, upper) = (lower.expect("lower"), upper.expect("upper"));
        assert!(upper > lower);
        // DST transitions may shift the wall-clock rendering but the bound
        // order never breaks, and an ordinary day is ~24 h.
        assert!(upper - lower > 23 * 3600 * 1000);
        assert!(upper - lower < 25 * 3600 * 1000);
    }

    #[test]
    fn unbounded_range_has_no_bounds() {
        let (lower, upper) = range_bounds_ms(None, None);
        assert!(lower.is_none() && upper.is_none());
        let day = NaiveDate::from_ymd_opt(2026, 12, 9).expect("valid date");
        let (lower, _) = range_bounds_ms(Some(day), None);
        assert!(lower.is_some());
    }

    #[test]
    fn duration_never_negative() {
        let row = IntervalRow {
            id: 1,
            kind: "active".into(),
            category: "work".into(),
            app_id: Some("test".into()),
            title: None,
            start_ms: 1000,
            end_ms: 500,
            note: None,
            tags: Vec::new(),
            group_id: None,
            project: None,
        };
        assert_eq!(row.duration_ms(), 0);
    }

    /// Seeded project DB: two project rows + one unassigned.
    fn seed_project_db() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-project-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                category TEXT,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id INTEGER,
                project TEXT,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL
            );
            INSERT INTO intervals (kind, category, app_id, project, start_ms, end_ms)
                VALUES ('active', 'work', 'ff', 'demo', 1000, 2000);
            INSERT INTO intervals (kind, category, app_id, project, start_ms, end_ms)
                VALUES ('active', 'other', 'term', 'sandbox', 3000, 4000);
            INSERT INTO intervals (kind, category, app_id, project, start_ms, end_ms)
                VALUES ('active', 'other', 'term', NULL, 5000, 6000);
            INSERT INTO intervals (kind, app_id, start_ms, end_ms)
                VALUES ('idle', NULL, 7000, 8000);",
        )
        .expect("seed");
        path
    }

    #[test]
    fn project_round_trip_load_filter_assign() {
        let path = seed_project_db();

        // Load: project column read through.
        let all = super::load_range_at(&path, None, None, &[], &ProjectFilter::default());
        assert_eq!(all.intervals.len(), 4);
        assert_eq!(all.intervals[0].project.as_deref(), Some("demo"));
        assert_eq!(all.intervals[2].project, None);

        // Legacy DB without the column reads as unassigned and the
        // named filter degrades to no-op instead of erroring.
        let legacy = std::env::temp_dir().join(format!(
            "activity-viewer-legacy-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&legacy);
        let conn = rusqlite::Connection::open(&legacy).expect("open legacy");
        conn.execute_batch(
            "CREATE TABLE intervals (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, \
                app_id TEXT, title TEXT, window_id TEXT, workspace_id INTEGER, \
                start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL); \
             INSERT INTO intervals (kind, app_id, start_ms, end_ms) VALUES ('active', 'ff', 1, 2);",
        )
        .expect("seed legacy");
        let legacy_all = super::load_range_at(&legacy, None, None, &[], &ProjectFilter::default());
        assert_eq!(legacy_all.intervals.len(), 1);
        assert_eq!(legacy_all.intervals[0].project, None);
        let legacy_named =
            super::load_range_at(&legacy, None, None, &[], &ProjectFilter::Named("x".into()));
        assert_eq!(legacy_named.intervals.len(), 1, "named filter degrades to no-op");

        // Named + unassigned filters on the real schema.
        let named = super::load_range_at(&path, None, None, &[], &ProjectFilter::Named("sandbox".into()));
        assert_eq!(named.intervals.len(), 1);
        assert_eq!(named.intervals[0].project.as_deref(), Some("sandbox"));
        // Unassigned: the NULL row plus the idle row (idle carries no
        // project by construction, so it reads as unassigned too).
        let unassigned =
            super::load_range_at(&path, None, None, &[], &ProjectFilter::Unassigned);
        assert_eq!(unassigned.intervals.len(), 2);
        assert!(unassigned.intervals.iter().all(|r| r.project.is_none()));

        // Batch assign + clear round trip (undo payload shape). Only row
        // 1 is touched so the seeded sandbox row survives for the distinct
        // check below.
        let changed = super::set_project_many_at(&path, &[1, 3], Some("demo")).expect("assign");
        assert_eq!(changed, 2);
        let named = super::load_range_at(&path, None, None, &[], &ProjectFilter::Named("demo".into()));
        assert_eq!(named.intervals.len(), 2);
        let cleared = super::set_project_many_at(&path, &[1, 3], None).expect("clear");
        assert_eq!(cleared, 2);
        let unassigned =
            super::load_range_at(&path, None, None, &[], &ProjectFilter::Unassigned);
        // rows 1 and 3 back to NULL plus row 4 (idle); row 2 stays sandbox.
        assert_eq!(unassigned.intervals.len(), 3);

        // Distinct list is sorted, deduplicated, skips empties.
        let distinct = super::distinct_projects_at(&path);
        assert!(distinct.contains(&"sandbox".to_string()));
        let mut sorted = distinct.clone();
        sorted.sort();
        assert_eq!(distinct, sorted);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&legacy);
    }

    #[test]
    fn project_report_aggregates_days_and_projects() {
        let day = |h: i64, m: i64, s_: i64| -> i64 {
            // Anchor inside today (local) so the date mapping is stable.
            let today = local_date_from_ms(chrono::Utc::now().timestamp_millis());
            let midnight = today.and_hms_opt(0, 0, 0).expect("midnight");
            midnight.and_local_timezone(chrono::Local).single().expect("local ts")
                .timestamp_millis()
                + h * 3_600_000 + m * 60_000 + s_ * 1_000
        };
        let mk = |kind: &str, project: Option<&str>, start: i64, end: i64| IntervalRow {
            id: 0,
            kind: kind.into(),
            category: "work".into(),
            app_id: Some("app".into()),
            title: None,
            start_ms: start,
            end_ms: end,
            note: None,
            tags: Vec::new(),
            group_id: None,
            project: project.map(Into::into),
        };
        let rows = vec![
            mk("active", Some("demo"), day(9, 0, 0), day(10, 0, 0)),
            mk("active", Some("demo"), day(10, 0, 0), day(10, 30, 0)),
            mk("active", None, day(14, 0, 0), day(15, 0, 0)),
            mk("idle", Some("demo"), day(2, 0, 0), day(3, 0, 0)),
        ];
        let report = project_report_rows(&rows);
        assert_eq!(report.len(), 2, "idle skipped, same-day cells merged");
        // BTreeMap orders None (unassigned) before Some(project).
        assert_eq!(report[0].project, None);
        assert_eq!(report[0].duration_ms, 3_600_000);
        assert_eq!(report[0].project.as_deref(), None);
        assert_eq!(report[1].project.as_deref(), Some("demo"));
        assert_eq!(report[1].duration_ms, 5_400_000, "1h + 30min merged");

        let csv = export_report_csv(&report);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "date,project,hours");
        assert_eq!(lines.len(), 3);
        assert!(lines[1].ends_with(",unassigned,1.00"));
        assert!(lines[2].ends_with(",demo,1.50"));
    }

    #[test]
    fn project_report_splits_intervals_across_midnight() {
        let today = local_date_from_ms(chrono::Utc::now().timestamp_millis());
        let local_ts = |h: u32, m: u32| -> i64 {
            let dt = today.and_hms_opt(h, m, 0).expect("valid time");
            dt.and_local_timezone(chrono::Local).single().expect("local ts")
                .timestamp_millis()
        };
        // 23:00 -> 01:30 next day: 1h on today, 1.5h on tomorrow.
        // Tomorrow computed via date arithmetic (+24h arithmetic would
        // drift across a DST-change night and flake the test).
        let start = local_ts(23, 0);
        let tomorrow = today.succ_opt().expect("tomorrow");
        let end = tomorrow
            .and_hms_opt(1, 30, 0)
            .expect("valid time")
            .and_local_timezone(chrono::Local)
            .single()
            .expect("local ts")
            .timestamp_millis();
        let row = IntervalRow {
            id: 0,
            kind: "active".into(),
            category: "work".into(),
            app_id: Some("app".into()),
            title: None,
            start_ms: start,
            end_ms: end,
            note: None,
            tags: Vec::new(),
            group_id: None,
            project: Some("demo".into()),
        };
        let report = project_report_rows(&[row]);
        assert_eq!(report.len(), 2, "split at midnight");
        assert_eq!(report[0].date, today);
        assert_eq!(report[0].duration_ms, 3_600_000, "1h before midnight");
        assert_eq!(report[0].project.as_deref(), Some("demo"));
        assert_eq!(report[1].duration_ms, 5_400_000, "1.5h after midnight");
        assert_eq!(report[1].project.as_deref(), Some("demo"));
    }

    #[test]
    fn export_report_csv_quotes_comma_projects() {
        let rows = vec![ReportRow {
            date: NaiveDate::from_ymd_opt(2026, 12, 14).expect("date"),
            project: Some("acme, inc".into()),
            duration_ms: 1_800_000,
        }];
        let csv = export_report_csv(&rows);
        assert!(csv.contains("\"acme, inc\",0.50"), "{csv:?}");
    }

    #[test]
    fn export_carries_project() {
        let rows = vec![IntervalRow {
            id: 1,
            kind: "active".into(),
            category: "work".into(),
            app_id: Some("ff".into()),
            title: None,
            start_ms: 1000,
            end_ms: 2000,
            note: None,
            tags: Vec::new(),
            group_id: None,
            project: Some("demo".into()),
        }];
        let csv = export_csv(&rows);
        assert!(csv.starts_with("start_ms,end_ms,kind,category,app_id,title,note,tags,project"));
        assert!(csv.ends_with("demo\n"), "project column at row end: {csv:?}");
        let json = export_json(&rows);
        assert!(json.contains("\"project\": \"demo\""));
    }

    #[test]
    fn delete_range_at_removes_only_matching_rows() {
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-delete-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id TEXT,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL
            );
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 1000, 2000);
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('idle', 3000, 4000);
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 95_000_000, 95_000_500);",
        )
        .expect("seed");

        let day = NaiveDate::from_ymd_opt(1970, 1, 1).expect("valid date");
        let removed = super::delete_range_at(&path, Some(day), Some(day)).expect("delete");
        assert_eq!(removed, 2, "rows starting inside 1.1.1970 are removed");
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM intervals", [], |row| row.get(0))
            .expect("count");
        assert_eq!(left, 1, "the 95_000_000 ms row survives");

        // Notes: legacy DB has no `note` column; set_note_at adds it.
        let id: i64 = conn
            .query_row("SELECT id FROM intervals LIMIT 1", [], |row| row.get(0))
            .expect("id");
        super::set_note_at(&path, id, Some("focused work")).expect("set note");
        let (note, has_col): (Option<String>, i64) = conn
            .query_row(
                "SELECT note, (SELECT COUNT(*) FROM pragma_table_info('intervals') WHERE name = 'note') FROM intervals WHERE id = ?1",
                rusqlite::params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("note row");
        assert_eq!(note.as_deref(), Some("focused work"));
        assert_eq!(has_col, 1, "note column added on legacy db");
        super::set_note_at(&path, id, None).expect("clear note");
        let cleared: Option<String> = conn
            .query_row("SELECT note FROM intervals WHERE id = ?1", rusqlite::params![id], |row| row.get(0))
            .expect("cleared");
        assert!(cleared.is_none());

        // Single-row delete.
        let removed = super::delete_interval_at(&path, id).expect("delete one");
        assert!(removed, "existing id is removed");
        let removed = super::delete_interval_at(&path, id).expect("delete again");
        assert!(!removed, "unknown id reports false");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn group_and_ungroup_intervals() {
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-group-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id TEXT,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL
            );
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 1000, 2000);
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 4000, 5000);
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 6000, 8000);",
        )
        .expect("seed");

        // Grouping keeps every row: nothing is deleted, only the shared
        // id marks the block.
        let group = super::group_intervals_at(&path, &[1, 2, 3]).expect("group");
        assert_eq!(group, 1, "first group id");
        let grouped: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM intervals WHERE group_id = 1",
                [],
                |row| row.get(0),
            )
            .expect("grouped count");
        assert_eq!(grouped, 3, "all three rows stay, sharing one group");
        let bounds: (i64, i64) = conn
            .query_row(
                "SELECT start_ms, end_ms FROM intervals WHERE id = 2",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("bounds");
        assert_eq!(bounds, (4000, 5000), "member rows keep their own span");

        // Groups never overlap: regrouping members of an existing group
        // is refused.
        assert!(
            super::group_intervals_at(&path, &[1, 2]).is_err(),
            "members of an existing group cannot join a new one"
        );

        // Ungroup clears exactly the given rows.
        let cleared = super::ungroup_intervals_at(&path, &[1, 2]).expect("ungroup");
        assert_eq!(cleared, 2);
        let left: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM intervals WHERE group_id IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .expect("grouped left");
        assert_eq!(left, 1, "row 3 stays grouped");

        assert!(super::group_intervals_at(&path, &[1]).is_err(), "single id refuses");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn tags_unique_and_reusable() {
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-tags-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id TEXT,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL
            );
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 1000, 2000);
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 3000, 4000);
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 5000, 6000);",
        )
        .expect("seed");

        // Two tags on entry 1.
        let applied = super::set_tags_many_at(
            &path,
            &[1],
            &["audit".into(), " deep work ".into()],
        )
        .expect("set on 1");
        assert_eq!(applied, 1);
        let tags = super::tags_for_interval_at(&path, 1);
        assert_eq!(tags, vec!["audit", "deep work"], "sorted, trimmed");

        // Reuse `audit` on entry 2: still exactly two tag rows (UNIQUE).
        super::set_tags_many_at(&path, &[2], &["audit".into()]).expect("set on 2");
        let tag_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))
            .expect("tag rows");
        assert_eq!(tag_rows, 2, "reusing a tag never duplicates it");
        assert_eq!(super::tags_for_interval_at(&path, 2), vec!["audit"]);

        // Same set on several rows in one call (batch).
        let applied = super::set_tags_many_at(
            &path,
            &[1, 2, 3],
            &["audit".into(), "focus".into()],
        )
        .expect("batch set");
        assert_eq!(applied, 3);
        assert_eq!(super::tags_for_interval_at(&path, 3), vec!["audit", "focus"]);
        assert_eq!(super::tags_for_interval_at(&path, 1), vec!["audit", "focus"]);

        // Clearing leaves the tag definitions in place (reusable later).
        super::set_tags_many_at(&path, &[1, 2, 3], &[]).expect("clear");
        let links: i64 = conn
            .query_row("SELECT COUNT(*) FROM interval_tags", [], |row| row.get(0))
            .expect("links");
        assert_eq!(links, 0, "all links cleared");
        let tag_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))
            .expect("tag rows");
        assert_eq!(tag_rows, 3, "tag definitions survive clearing");

        // Setting a cleared tag again reuses the existing definition.
        super::set_tags_many_at(&path, &[1], &["focus".into()]).expect("re-set");
        let tag_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))
            .expect("tag rows");
        assert_eq!(tag_rows, 3, "no duplicate tag rows after reuse");

        // Orphan pruning: deleting an interval drops its links on the
        // next tag write.
        conn.execute("DELETE FROM intervals WHERE id = 3", [])
            .expect("delete interval");
        super::set_tags_many_at(&path, &[1], &["focus".into()]).expect("prune pass");
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM interval_tags WHERE interval_id NOT IN \
                 (SELECT id FROM intervals)",
                [],
                |row| row.get(0),
            )
            .expect("orphans");
        assert_eq!(orphans, 0, "links of deleted intervals are pruned");

        // Empty-name and duplicate inputs collapse into one tag.
        super::set_tags_many_at(
            &path,
            &[2],
            &["  ".into(), "focus".into(), "focus".into()],
        )
        .expect("dedupe");
        assert_eq!(super::tags_for_interval_at(&path, 2), vec!["focus"]);

        // Rename follows the links: both entries keep carrying the tag
        // under its new name. ("deep work" still exists as a definition
        // from the earlier steps, so the fresh name must not collide.)
        super::rename_tag_at(&path, "focus", "quiet").expect("rename");
        assert_eq!(super::tags_for_interval_at(&path, 2), vec!["quiet"]);
        assert_eq!(super::tags_for_interval_at(&path, 1), vec!["quiet"]);
        assert!(
            super::rename_tag_at(&path, "audit", "quiet").is_err(),
            "renaming onto an existing name is refused"
        );
        assert!(super::rename_tag_at(&path, "audit", "  ").is_err(), "empty name refused");
        assert!(super::rename_tag_at(&path, "nope", "x").is_err(), "unknown tag refused");

        // Delete removes the definition and every link, nothing else.
        super::delete_tag_at(&path, "quiet").expect("delete tag");
        assert!(super::tags_for_interval_at(&path, 1).is_empty(), "links gone");
        assert!(super::tags_for_interval_at(&path, 2).is_empty(), "links gone");
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))
            .expect("tags left");
        assert_eq!(left, 2, "'audit' and 'deep work' remain");
        assert!(super::delete_tag_at(&path, "quiet").is_err(), "unknown tag refused");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn batch_category_and_delete() {
        let path = std::env::temp_dir().join(format!(
            "activity-viewer-batch-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open test db");
        conn.execute_batch(
            "CREATE TABLE intervals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                app_id TEXT,
                title TEXT,
                window_id TEXT,
                workspace_id TEXT,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL
            );
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 1000, 2000);
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('idle', 3000, 4000);
            INSERT INTO intervals (kind, start_ms, end_ms) VALUES ('active', 5000, 6000);",
        )
        .expect("seed");

        // Legacy db: batch category write adds the column itself.
        let updated =
            super::set_category_many_at(&path, &[1, 2], "work").expect("batch category");
        assert_eq!(updated, 2);
        let work: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM intervals WHERE category = 'work'",
                [],
                |row| row.get(0),
            )
            .expect("count work");
        assert_eq!(work, 2, "ids 1 and 2 are work, 3 stays other (default)");

        let removed = super::delete_many_at(&path, &[1, 3, 999]).expect("batch delete");
        assert_eq!(removed, 2, "ids 1 and 3 removed, unknown 999 skipped");
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM intervals", [], |row| row.get(0))
            .expect("count left");
        assert_eq!(left, 1);

        // Batch note: one text applied to several rows in one transaction.
        let updated = super::set_note_many_at(&path, &[2, 999], Some("sprint review"))
            .expect("batch note");
        assert_eq!(updated, 1, "unknown id 999 skipped");
        let note: String = conn
            .query_row("SELECT note FROM intervals WHERE id = 2", [], |row| row.get(0))
            .expect("note");
        assert_eq!(note, "sprint review");
        let cleared = super::set_note_many_at(&path, &[2], None).expect("clear batch note");
        assert_eq!(cleared, 1);
        let note: Option<String> = conn
            .query_row("SELECT note FROM intervals WHERE id = 2", [], |row| row.get(0))
            .expect("cleared note");
        assert!(note.is_none());
        let _ = std::fs::remove_file(&path);
    }

}
