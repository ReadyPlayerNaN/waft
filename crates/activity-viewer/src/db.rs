//! Read-only access to the activity log database.
//!
//! The activity daemon owns the database and keeps it in WAL mode, so this
//! viewer opens it read-only and never blocks recording. Intervals are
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
    pub kind: String,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub start_ms: i64,
    pub end_ms: i64,
}

impl IntervalRow {
    pub fn duration_ms(&self) -> i64 {
        // Clamp at zero: a malformed row must never inflate totals.
        self.end_ms.saturating_sub(self.start_ms).max(0)
    }
}

/// Everything the day view shows for one date.
#[derive(Debug, Default)]
pub struct DayData {
    pub intervals: Vec<IntervalRow>,
    /// `(app_id, total_ms)` sorted by total descending.
    pub app_totals: Vec<(String, i64)>,
    pub active_ms: i64,
    pub idle_ms: i64,
    pub locked_ms: i64,
    /// False when the database is missing or unreadable.
    pub db_available: bool,
}

fn day_bounds_ms(day: NaiveDate) -> (i64, i64) {
    let start = day
        .and_hms_opt(0, 0, 0)
        .expect("midnight is a valid time");
    let next = day
        .succ_opt()
        .expect("date far from NaiveDate limits")
        .and_hms_opt(0, 0, 0)
        .expect("midnight is a valid time");
    let to_ms = |t: chrono::NaiveDateTime| {
        chrono::Local
            .from_local_datetime(&t)
            .single()
            .map(|dt| dt.timestamp_millis())
            .unwrap_or_else(|| t.and_utc().timestamp_millis())
    };
    (to_ms(start), to_ms(next))
}

/// Load one local day from the database.
pub fn load_day(day: NaiveDate) -> DayData {
    let Some(path) = db_path() else {
        log::warn!("[activity-viewer] no state dir, showing empty view");
        return DayData::default();
    };
    if !path.exists() {
        return DayData::default();
    }

    let conn = match rusqlite::Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) {
        Ok(conn) => conn,
        Err(e) => {
            log::warn!("[activity-viewer] cannot open {path:?}: {e}");
            return DayData::default();
        }
    };

    let (from_ms, until_ms) = day_bounds_ms(day);
    let mut data = DayData {
        db_available: true,
        ..DayData::default()
    };

    let query = "SELECT kind, app_id, title, start_ms, end_ms \
                 FROM intervals \
                 WHERE start_ms >= ?1 AND start_ms < ?2 \
                 ORDER BY start_ms";
    let result = conn
        .prepare(query)
        .and_then(|mut stmt| {
            stmt.query_map(rusqlite::params![from_ms, until_ms], |row| {
                Ok(IntervalRow {
                    kind: row.get(0)?,
                    app_id: row.get(1)?,
                    title: row.get(2)?,
                    start_ms: row.get(3)?,
                    end_ms: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, rusqlite::Error>>()
        });

    match result {
        Ok(intervals) => {
            let mut app_ms: std::collections::HashMap<String, i64> =
                std::collections::HashMap::new();
            for row in &intervals {
                match row.kind.as_str() {
                    "active" => {
                        data.active_ms += row.duration_ms();
                        if let Some(app) = &row.app_id {
                            *app_ms.entry(app.clone()).or_default() += row.duration_ms();
                        }
                    }
                    "idle" => data.idle_ms += row.duration_ms(),
                    "locked" => data.locked_ms += row.duration_ms(),
                    other => log::warn!("[activity-viewer] unknown interval kind: {other}"),
                }
            }
            let mut totals: Vec<(String, i64)> = app_ms.into_iter().collect();
            totals.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            data.app_totals = totals;
            data.intervals = intervals;
        }
        Err(e) => {
            log::warn!("[activity-viewer] query failed: {e}");
        }
    }

    data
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let (from, until) = day_bounds_ms(day);
        assert!(until > from);
        // Exactly 24 h apart in ordinary time; DST transitions may shift the
        // wall-clock rendering but the bound order never breaks.
        assert!(until - from > 23 * 3600 * 1000);
    }

    #[test]
    fn duration_never_negative() {
        let row = IntervalRow {
            kind: "active".into(),
            app_id: Some("test".into()),
            title: None,
            start_ms: 1000,
            end_ms: 500,
        };
        assert_eq!(row.duration_ms(), 0);
    }
}
