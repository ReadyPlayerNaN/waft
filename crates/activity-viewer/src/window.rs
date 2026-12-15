//! The activity viewer window: an arbitrary date range at a time.
//!
//! Structure (ToolbarView):
//!   HeaderBar   [calendar] [prev] [next] ... range label ... [view ▾] [menu]
//!   content     stats columns -> records/applications stack
//!   bottom bar  selection ActionBar (revealed only while rows are picked)
//!
//! The range is resolved from a preset (today, yesterday, this week,
//! last 7 days, this month, all) or from two explicit dates. Stepping with
//! prev/next shifts both bounds by the current span. Both stack pages are
//! built once and only refilled on data changes, so switching views never
//! rebuilds anything (no flicker).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use chrono::{Datelike, NaiveDate, TimeZone, Utc};
use gtk::glib;
use gtk::gdk;

use crate::db::{self, RangeData};
use crate::i18n::{t, t_args};
use waft_client::ClientEvent;
use waft_protocol::entity::activity::ACTIVITY_STATUS_ENTITY_TYPE;
use waft_protocol::{AppNotification, Urn};

/// `1 h 25 min` / `25 min` / `0 min` - shared formatting for all durations.
pub fn fmt_duration(ms: i64) -> String {
    let total_minutes = ms / 60_000;
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    if hours > 0 {
        format!("{hours} h {minutes} min")
    } else {
        format!("{minutes} min")
    }
}

fn fmt_clock(ms: i64) -> String {
    chrono::Local
        .timestamp_millis_opt(ms)
        .earliest()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".to_string())
}

fn local_date(ms: i64) -> NaiveDate {
    db::local_date_from_ms(ms)
}

/// Local epoch-ms of `day` at wall-clock `time`. DST-nonexistent times
/// fall back to the UTC interpretation (same rule as `range_bounds_ms`).
fn local_day_ms(day: NaiveDate, time: chrono::NaiveTime) -> i64 {
    let dt = day.and_time(time);
    chrono::Local
        .from_local_datetime(&dt)
        .single()
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|| dt.and_utc().timestamp_millis())
}

/// True when the shown range covers `today` (unbounded sides always do).
/// Live daemon updates only affect the recorded data, so refreshing a
/// purely historical range is pointless.
fn range_includes_today(
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    today: NaiveDate,
) -> bool {
    from.is_none_or(|f| f <= today) && to.is_none_or(|t| t >= today)
}

/// True for daemon notifications that may change the recorded data
/// (any `activity/*` entity update, removal or staleness marker).
fn live_relevant(entity_type: Option<&String>, urn: &Urn) -> bool {
    entity_type.is_some_and(|t| t == ACTIVITY_STATUS_ENTITY_TYPE)
        || urn.as_str().starts_with("activity/")
}

fn fmt_date(day: NaiveDate) -> String {
    format!(
        "{} {}",
        t(&format!("viewer-weekday-{}", db::weekday_key_suffix(day))),
        day.format("%d.%m.%Y")
    )
}

/// Header label for the shown range.
fn range_label(from: Option<NaiveDate>, to: Option<NaiveDate>) -> String {
    match (from, to) {
        (Some(f), Some(t)) if f == t => fmt_date(f),
        (Some(f), Some(t)) => format!("{} – {}", fmt_short(f), fmt_date(t)),
        _ => t("viewer-preset-all"),
    }
}

fn fmt_short(day: NaiveDate) -> String {
    format!(
        "{} {}",
        t(&format!("viewer-weekday-{}", db::weekday_key_suffix(day))),
        day.format("%d.%m.")
    )
}

/// Timeline rows rendered per rebuild; totals stay complete.
const TIMELINE_CAP: usize = 400;

/// Quiet window for live refreshes: at most one reload per window, and
/// the last change lands ~one window after it settles (throttle with a
/// trailing edge). One deadline per burst, no polling.
const LIVE_QUIET: std::time::Duration = std::time::Duration::from_millis(2000);

/// Shared redraw handle of the custom range calendar.
type RedrawHandle = std::rc::Rc<std::cell::RefCell<Option<Box<dyn Fn()>>>>;

/// View model of the custom range calendar: the displayed month and the
/// picked [from, to] range.
#[derive(Debug, Clone, Copy)]
struct MonthCal {
    view: (i32, u32),
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
}

/// Shift a (year, month) view by whole months.
fn month_view_shift(view: (i32, u32), delta: i32) -> (i32, u32) {
    let total = view.0 * 12 + view.1 as i32 - 1 + delta;
    (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32)
}

/// Rebuild the month grid: weekday header, dimmed adjacent-month days,
/// range endpoints in accent color, in-range days lightly tinted.
/// Classic two-click picking: first click sets Od, second sets Do
/// (swapped automatically when the second date precedes the first).
fn month_grid_fill(
    grid: &gtk::Grid,
    label: &gtk::Label,
    cal: &std::rc::Rc<std::cell::RefCell<MonthCal>>,
    redraw: &RedrawHandle,
    from_entry: &gtk::Entry,
    to_entry: &gtk::Entry,
) {
    while let Some(child) = grid.first_child() {
        grid.remove(&child);
    }
    let c = cal.borrow();
    let (year, month) = c.view;
    label.set_text(&format!("{} {year}", t(&format!("viewer-month-{month}"))));

    for (col, key) in ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
        .into_iter()
        .enumerate()
    {
        grid.attach(
            &gtk::Label::builder()
                .label(t(&format!("viewer-day-{key}")))
                .css_classes(["dim-label", "caption"])
                .build(),
            col as i32,
            0,
            1,
            1,
        );
    }

    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid first of month");
    let lead = first.weekday().num_days_from_monday() as i32;
    let total = lead + first.num_days_in_month() as i32;
    let rows = (total + 6) / 7;

    let mut date = first - chrono::Days::new(lead as u64);
    for i in 0..(rows * 7) {
        let col = i % 7;
        let row = 1 + i / 7;
        let in_month = i >= lead && i < total;
        let is_from = c.from == Some(date);
        let is_to = c.to == Some(date);
        let mid = match (c.from, c.to) {
            (Some(f), Some(t)) => date > f && date < t,
            _ => false,
        };
        let mut classes = vec!["day-cell", "flat"];
        if !in_month {
            classes.push("day-other");
        }
        if is_from || is_to {
            // flat would suppress the theme accent background.
            classes.retain(|c| *c != "flat");
            classes.push("suggested-action");
        } else if mid {
            classes.push("day-mid");
        }
        let button = gtk::Button::builder()
            .label(date.day().to_string())
            .css_classes(classes)
            .sensitive(in_month)
            .focusable(false)
            .build();

        let cal = cal.clone();
        let redraw = redraw.clone();
        let from_entry = from_entry.clone();
        let to_entry = to_entry.clone();
        let picked = date;
        button.connect_clicked(move |_| {
            {
                let mut c = cal.borrow_mut();
                match (c.from, c.to) {
                    (_, Some(_)) | (None, _) => {
                        c.from = Some(picked);
                        c.to = None;
                    }
                    (Some(from), None) => {
                        if picked < from {
                            c.from = Some(picked);
                            c.to = Some(from);
                        } else {
                            c.to = Some(picked);
                        }
                    }
                }
            }
            let c = cal.borrow();
            if let Some(from) = c.from {
                from_entry.set_text(&from.format("%d.%m.%Y").to_string());
            }
            if let Some(to) = c.to {
                to_entry.set_text(&to.format("%d.%m.%Y").to_string());
            }
            drop(c);
            if let Some(fill) = redraw.borrow().as_ref() {
                fill();
            }
        });
        grid.attach(&button, col, row, 1, 1);
        date = date.succ_opt().expect("date before 262000 CE");
    }
}

/// Selectable period presets. `resolve` derives explicit bounds from an
/// anchor (always "today" at selection time).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preset {
    Today,
    Yesterday,
    ThisWeek,
    LastWeek,
    ThisMonth,
    PrevMonth,
}

impl Preset {
    const ALL: [Preset; 6] = [
        Preset::Today,
        Preset::Yesterday,
        Preset::ThisWeek,
        Preset::LastWeek,
        Preset::ThisMonth,
        Preset::PrevMonth,
    ];

    fn label_key(self) -> &'static str {
        match self {
            Preset::Today => "viewer-preset-today",
            Preset::Yesterday => "viewer-preset-yesterday",
            Preset::ThisWeek => "viewer-preset-this-week",
            Preset::LastWeek => "viewer-preset-last-week",
            Preset::ThisMonth => "viewer-preset-this-month",
            Preset::PrevMonth => "viewer-preset-prev-month",
        }
    }

    fn resolve(self, today: NaiveDate) -> (Option<NaiveDate>, Option<NaiveDate>) {
        match self {
            Preset::Today => (Some(today), Some(today)),
            Preset::Yesterday => {
                let y = today.pred_opt().expect("date before 262000 CE");
                (Some(y), Some(y))
            }
            Preset::ThisWeek => {
                let monday = today - chrono::Days::new(today.weekday().num_days_from_monday() as u64);
                (Some(monday), Some(today))
            }
            Preset::LastWeek => {
                let monday = today - chrono::Days::new(today.weekday().num_days_from_monday() as u64);
                let last = monday.pred_opt().expect("date before 262000 CE");
                (Some(monday - chrono::Days::new(7)), Some(last))
            }
            Preset::ThisMonth => {
                let first =
                    NaiveDate::from_ymd_opt(today.year(), today.month(), 1).expect("valid first of month");
                (Some(first), Some(today))
            }
            Preset::PrevMonth => {
                let first =
                    NaiveDate::from_ymd_opt(today.year(), today.month(), 1).expect("valid first of month");
                let prev_last = first.pred_opt().expect("date before 262000 CE");
                let prev_first = NaiveDate::from_ymd_opt(prev_last.year(), prev_last.month(), 1)
                    .expect("valid first of month");
                (Some(prev_first), Some(prev_last))
            }
        }
    }
}

/// Shift an inclusive `[from, to]` range by `days`. `None` bounds (all
/// history) cannot be stepped.
fn shift_range(
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    days: i64,
) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let shift = |d: Option<NaiveDate>| -> Option<NaiveDate> {
        d.and_then(|date| {
            if days >= 0 {
                date.checked_add_signed(chrono::Duration::days(days))
            } else {
                date.checked_sub_signed(chrono::Duration::days(-days))
            }
        })
    };
    (shift(from), shift(to))
}

/// Inclusive span of the shown range in days (stepping unit).
fn step_days(from: Option<NaiveDate>, to: Option<NaiveDate>) -> i64 {
    match (from, to) {
        (Some(f), Some(t)) => (t - f).num_days() + 1,
        _ => 1,
    }
}


/// Everything the right-click menu needs about one interval (owned, so a
/// menu can outlive the rebuild that produced it).
#[derive(Clone)]
/// One reversible viewer edit. In-memory only: closing the window
/// discards the history, and the restored rows keep their original ids.
enum UndoAction {
    /// Rows removed by delete (single, batch or range) with their tags.
    Delete(Vec<db::FullInterval>),
    /// Split: the first half used to reach `old_end`; `new_id` is the
    /// second half created by the cut.
    Split {
        first_id: i64,
        start: i64,
        old_end: i64,
        new_id: i64,
    },
    /// Manual time edit: the span before it was moved.
    EditTimes { id: i64, start: i64, end: i64 },
    /// Project batch assignment: per-row previous values.
    Project(Vec<(i64, Option<String>)>),
}

struct RowMenuInfo {
    id: i64,
    kind: String,
    category: String,
    has_note: bool,
    /// Set on the aggregate row representing a group: menu actions then
    /// apply to every member and the menu offers ungrouping instead of
    /// grouping.
    group_members: Option<Vec<i64>>,
}

/// True when the row-local point (px, py) falls inside `widget`'s
/// allocation. `pick()` is unreliable under display scaling (returns None
/// or the wrong widget), so clicks are resolved by geometry instead.
fn row_point_in(widget: &gtk::Widget, container: &gtk::Widget, px: f64, py: f64) -> bool {
    let Some((ox, oy)) = container.translate_coordinates(widget, 0.0, 0.0) else {
        return false;
    };
    let alloc = widget.allocation();
    let (wx, wy) = (-ox, -oy);
    px >= wx
        && px < wx + f64::from(alloc.width())
        && py >= wy
        && py < wy + f64::from(alloc.height())
}

/// Mutable viewer state shared with widget callbacks. Every `RefCell` is
/// borrowed briefly and never across a call that can emit a signal.
struct ViewState {
    window: adw::ApplicationWindow,
    /// Bottom edge revealer that shows/hides the floating batch bar.
    batch_revealer: gtk::Revealer,
    date_label: gtk::Label,
    view_button: gtk::MenuButton,
    prev_button: gtk::Button,
    next_button: gtk::Button,
    menu_delete_button: gtk::Button,
    stats_box: gtk::Box,
    stack: gtk::Stack,
    records_box: gtk::Box,
    apps_box: gtk::Box,
    empty_box: gtk::Box,
    empty_title: gtk::Label,
    empty_body: gtk::Label,
    batch_count_label: gtk::Label,
    batch_close_button: gtk::Button,
    batch_menu_button: gtk::MenuButton,
    batch_work_item: gtk::Button,
    batch_other_item: gtk::Button,
    batch_project_item: gtk::Button,
    batch_note_item: gtk::Button,
    batch_tag_item: gtk::Button,
    batch_group_item: gtk::Button,
    batch_ungroup_item: gtk::Button,
    batch_split_item: gtk::Button,
    batch_delete_button: gtk::Button,
    scrolled: gtk::ScrolledWindow,
    today: NaiveDate,
    from: Cell<Option<NaiveDate>>,
    to: Cell<Option<NaiveDate>>,
    /// Selection mode is on from the first row click; it ends when the
    /// close button is used, a mutation finishes, or the last row is
    /// deselected.
    selecting: Cell<bool>,
    selected: RefCell<HashSet<i64>>,
    /// Live check buttons of the current records page, keyed by interval id.
    checks: RefCell<std::collections::HashMap<i64, gtk::CheckButton>>,
    /// Left row slot (app icon / checkbox stack) of the current page.
    slots: RefCell<std::collections::HashMap<i64, gtk::Stack>>,
    /// Notes of the intervals on the current records page (editor prefill).
    notes: RefCell<std::collections::HashMap<i64, Option<String>>>,
    /// Categories of the current records page (batch menu no-op hiding).
    categories: RefCell<std::collections::HashMap<i64, String>>,
    /// Kinds of the current records page (split/merge menu context).
    kinds: RefCell<std::collections::HashMap<i64, String>>,
    /// Group membership of the current page (ungroup sensitivity).
    groups: RefCell<std::collections::HashMap<i64, Option<i64>>>,
    /// (start_ms, end_ms) of the current page (split dialog prefill
    /// and bounds validation).
    times: RefCell<std::collections::HashMap<i64, (i64, i64)>>,
    /// Active tag filter (ANY-of semantics); empty = unfiltered.
    tag_filter: RefCell<Vec<String>>,
    /// Project container restriction (F3 agenda); opt-in display — the
    /// whole section stays invisible until project data exists.
    project_filter: RefCell<db::ProjectFilter>,
    /// The rows currently shown (export source; respects the tag filter).
    last_intervals: RefCell<Vec<db::IntervalRow>>,
    /// Export items in the hamburger menu.
    export_csv_item: gtk::Button,
    /// Timesheet report button (day x project matrix); visible only when
    /// the loaded range carries project data (opt-in display).
    report_button: gtk::Button,
    export_json_item: gtk::Button,
    /// Undo history (most recent last) and its header button.
    /// Capped: `UndoAction::Delete` carries full row snapshots, so an
    /// uncapped stack would grow without bound over a long session.
    /// 100 entries is far beyond any realistic undo reach.
    undo_stack: RefCell<Vec<UndoAction>>,
    undo_button: gtk::Button,
    /// How many rows the current rebuild shows; a "load more" button at
    /// the tail extends it. Resets when the range changes.
    render_limit: Cell<usize>,
    /// Range of the last refresh (render_limit reset detection).
    last_range: Cell<(Option<NaiveDate>, Option<NaiveDate>)>,
    /// Live updates toggle: paused ignores daemon notifications (the
    /// subscription itself stays, tracking is not affected).
    live_paused: Cell<bool>,
    /// Daemon reachability (header button sensitivity + tooltip).
    daemon_up: Cell<bool>,
    /// Throttle guard: a quiet-window deadline is already scheduled; new
    /// notifications only set `live_dirty` instead of stacking timers.
    live_scheduled: Cell<bool>,
    /// A live notification arrived since the last refresh (also set while
    /// paused, so unpausing knows there is something to catch up on).
    live_dirty: Cell<bool>,
    /// Header toggle switching live updates.
    live_button: gtk::ToggleButton,
}

impl ViewState {
    fn selected_ids(&self) -> Vec<i64> {
        self.selected.borrow().iter().copied().collect()
    }

    /// Sync the batch bar with the selection; leaving zero selected rows
    /// ends selection mode entirely (checkboxes and the bar hide).
    fn update_batch_count(&self) {
        let count = self.selected.borrow().len();
        if count == 0 && self.selecting.get() {
            self.selecting.set(false);
            let buttons: Vec<gtk::CheckButton> = self.checks.borrow().values().cloned().collect();
            for check in buttons {
                check.set_active(false);
            }
            for slot in self.slots.borrow().values() {
                slot.set_visible_child_name("icon");
            }
            self.batch_revealer.set_reveal_child(false);
        }
        self.batch_count_label.set_text(&count.to_string());
        let has_rows = count > 0;
        self.batch_delete_button.set_sensitive(has_rows);
        self.batch_menu_button.set_sensitive(has_rows);
        self.batch_project_item.set_sensitive(has_rows);
        self.batch_note_item.set_sensitive(has_rows);
        self.batch_tag_item.set_sensitive(has_rows);
        // Group needs two or more rows and none of them may already
        // belong to a group (no overlaps); ungroup appears when every
        // picked row belongs to the same existing group; split applies
        // to a single picked row.
        let none_grouped = {
            let groups = self.groups.borrow();
            self.selected
                .borrow()
                .iter()
                .all(|id| groups.get(id).copied().flatten().is_none())
        };
        self.batch_group_item.set_sensitive(count >= 2 && none_grouped);
        let ungroup_ready = if count >= 1 {
            let groups = self.groups.borrow();
            let mut all_in_one = true;
            let mut first: Option<i64> = None;
            for id in self.selected.borrow().iter() {
                let Some(group) = groups.get(id).copied().flatten() else {
                    all_in_one = false;
                    break;
                };
                match first {
                    None => first = Some(group),
                    Some(want) if want != group => {
                        all_in_one = false;
                        break;
                    }
                    _ => {}
                }
            }
            all_in_one
        } else {
            false
        };
        self.batch_ungroup_item.set_sensitive(ungroup_ready);
        self.batch_split_item.set_sensitive(count == 1);
        // A category action that would change nothing on every picked row
        // is hidden instead of being a no-op.
        let selected = self.selected.borrow();
        let categories = self.categories.borrow();
        let all = |wanted: &str| {
            selected
                .iter()
                .all(|id| categories.get(id).map(String::as_str) == Some(wanted))
        };
        self.batch_work_item.set_visible(!(has_rows && all("work")));
        self.batch_other_item.set_visible(!(has_rows && all("other")));
    }

    /// Selection mode is on from the first row click until the close
    /// button (or a successful mutation) ends it.
    fn enter_selection(&self, id: i64) {
        self.selecting.set(true);
        // Swap the left row slot from the app icon to the checkbox.
        for slot in self.slots.borrow().values() {
            slot.set_visible_child_name("check");
        }
        let added = self.selected.borrow_mut().insert(id);
        if added
            && let Some(check) = self.checks.borrow().get(&id)
        {
            // `set_active` runs the toggled handler, which is a no-op
            // here: the id is already in the set.
            check.set_active(true);
        }
        self.update_batch_count();
        self.batch_revealer.set_reveal_child(true);
    }

    fn toggle_row(&self, id: i64) {
        let was_selected = self.selected.borrow_mut().remove(&id);
        if was_selected {
            if let Some(check) = self.checks.borrow().get(&id) {
                check.set_active(false);
            }
        } else {
            self.enter_selection(id);
        }
        self.update_batch_count();
    }

    /// Record one reversible edit and enable the undo button.
    fn push_undo(&self, action: UndoAction) {
        const UNDO_STACK_CAP: usize = 100;
        let mut stack = self.undo_stack.borrow_mut();
        if stack.len() >= UNDO_STACK_CAP {
            // Drop the oldest entries; Vec::drain keeps the tail order.
            let excess = stack.len() + 1 - UNDO_STACK_CAP;
            stack.drain(..excess);
        }
        stack.push(action);
        drop(stack);
        self.undo_button.set_sensitive(true);
    }

    /// Reverse the most recent edit and reload.
    fn undo_last(self: &Rc<Self>) {
        let Some(action) = self.undo_stack.borrow_mut().pop() else {
            return;
        };
        self.undo_button
            .set_sensitive(!self.undo_stack.borrow().is_empty());
        let ok = match action {
            UndoAction::Delete(rows) => db::restore_full(&rows).is_ok(),
            UndoAction::Split {
                first_id,
                start,
                old_end,
                new_id,
            } => {
                db::set_interval_times(first_id, start, old_end).is_ok()
                    && db::delete_many(&[new_id]).is_ok()
            }
            UndoAction::EditTimes { id, start, end } => {
                db::set_interval_times(id, start, end).is_ok()
            }
            UndoAction::Project(previous) => {
                // Restore each row's old value, grouped by project name
                // so one statement per distinct value suffices.
                let mut unnamed: Vec<i64> = Vec::new();
                let mut by_name: std::collections::BTreeMap<String, Vec<i64>> =
                    std::collections::BTreeMap::new();
                for (id, project) in &previous {
                    match project {
                        Some(name) => by_name.entry(name.clone()).or_default().push(*id),
                        None => unnamed.push(*id),
                    }
                }
                let mut ok = db::set_project_many(&unnamed, None).is_ok();
                for (name, ids) in &by_name {
                    ok = db::set_project_many(ids, Some(name)).is_ok() && ok;
                }
                ok
            }
        };
        if ok {
            self.mutate_finished();
        }
    }

    /// Daemon event router: connection state drives the header toggle,
    /// activity-entity notifications drive the debounced reload.
    fn on_daemon_event(self: &Rc<Self>, event: ClientEvent) {
        match event {
            ClientEvent::Connected => {
                log::info!("[activity-viewer] daemon connected — live updates on");
                self.daemon_up.set(true);
                self.update_live_button();
            }
            ClientEvent::Disconnected => {
                log::warn!("[activity-viewer] daemon disconnected — live updates off");
                self.daemon_up.set(false);
                self.update_live_button();
            }
            ClientEvent::Notification(notification) => match notification {
                AppNotification::EntityUpdated { urn, entity_type, .. }
                | AppNotification::EntityRemoved { urn, entity_type, .. }
                | AppNotification::EntityStale { urn, entity_type, .. }
                | AppNotification::EntityOutdated { urn, entity_type, .. }
                    if live_relevant(entity_type.as_ref(), &urn) =>
                {
                    log::info!("[activity-viewer] live tick from {urn}");
                    self.live_tick();
                }
                _ => {}
            },
        }
    }

    /// One live-update tick: mark the range dirty and, unless paused and
    /// unless a quiet-window deadline is already running, schedule one
    /// debounced reload. Churn bursts collapse into a single refresh.
    fn live_tick(self: &Rc<Self>) {
        if !range_includes_today(self.from.get(), self.to.get(), self.today) {
            return;
        }
        self.live_dirty.set(true);
        if self.live_paused.get() || self.live_scheduled.get() {
            return;
        }
        self.schedule_live_timer();
    }

    /// Run the refresh after one quiet window; keep throttling while new
    /// notifications keep arriving.
    fn schedule_live_timer(self: &Rc<Self>) {
        self.live_scheduled.set(true);
        let state = self.clone();
        glib::timeout_add_local_once(LIVE_QUIET, move || {
            state.live_scheduled.set(false);
            if state.live_paused.get() || !state.live_dirty.replace(false) {
                return;
            }
            log::debug!("[activity-viewer] live refresh (throttled)");
            state.refresh();
            if state.live_dirty.get()
                && !state.live_paused.get()
                && range_includes_today(state.from.get(), state.to.get(), state.today)
            {
                state.schedule_live_timer();
            }
        });
    }

    /// Reflect pause + daemon state in the header toggle.
    fn update_live_button(&self) {
        let button = &self.live_button;
        if !self.daemon_up.get() {
            button.set_sensitive(false);
            button.remove_css_class("suggested-action");
            button.set_icon_name("media-playback-start-symbolic");
            button.set_tooltip_text(Some(&t("viewer-live-unavailable")));
            return;
        }
        button.set_sensitive(true);
        if self.live_paused.get() {
            button.remove_css_class("suggested-action");
            button.set_icon_name("media-playback-start-symbolic");
            button.set_tooltip_text(Some(&t("viewer-live-off")));
        } else {
            button.add_css_class("suggested-action");
            button.set_icon_name("media-playback-pause-symbolic");
            button.set_tooltip_text(Some(&t("viewer-live-on")));
        }
    }

    /// Refresh after a selection-wide mutation: leave selection mode and
    /// reload the shown range.
    fn mutate_finished(self: &Rc<Self>) {
        self.exit_selection();
        self.refresh();
    }

    fn exit_selection(&self) {
        self.selecting.set(false);
        self.selected.borrow_mut().clear();
        // Close the borrow before `set_active`: the toggled handler runs
        // synchronously and touches the same RefCell.
        let buttons: Vec<gtk::CheckButton> = self.checks.borrow().values().cloned().collect();
        for check in buttons {
            check.set_active(false);
        }
        for slot in self.slots.borrow().values() {
            slot.set_visible_child_name("icon");
        }
        self.update_batch_count();
        self.batch_revealer.set_reveal_child(false);
    }

    fn refresh(self: &Rc<Self>) {
        // Keep the reading position across the rebuild.
        let scroll_pos = self.scrolled.vadjustment().value();

        let range = (self.from.get(), self.to.get());
        if self.last_range.get() != range {
            // A new period starts from the first page; mutations keep the
            // paging position.
            self.render_limit.set(TIMELINE_CAP);
        }
        self.last_range.set(range);
        let tags = self.tag_filter.borrow().clone();
        let project = self.project_filter.borrow().clone();
        let data = db::load_range_filtered(self.from.get(), self.to.get(), &tags, &project);
        *self.last_intervals.borrow_mut() = data.intervals.clone();
        self.date_label
            .set_text(&range_label(self.from.get(), self.to.get()));

        self.prev_button.set_sensitive(self.from.get().is_some());
        self.next_button
            .set_sensitive(self.to.get().is_some_and(|to| to < self.today));
        self.menu_delete_button
            .set_sensitive(data.db_available && data.interval_count() > 0);
        // Opt-in display: the report exists only when the range carries
        // project data.
        self.report_button
            .set_visible(data.intervals.iter().any(|r| r.project.is_some()));

        self.rebuild_stats(&data);
        self.rebuild_records(&data);
        self.rebuild_apps(&data);

        let has_db = data.db_available;
        let has_rows = data.interval_count() > 0;
        self.empty_box.set_visible(true);
        self.stats_box.set_visible(false);
        self.stack.set_visible(false);
        self.view_button.set_visible(false);
        if !has_db {
            self.empty_title.set_text(&t("viewer-no-database-title"));
            self.empty_body.set_text(&t("viewer-no-database-body"));
        } else if !has_rows {
            self.empty_title.set_text(&t("viewer-empty-title"));
            self.empty_body.set_text(&t("viewer-empty-body"));
        } else {
            self.empty_box.set_visible(false);
            self.stats_box.set_visible(true);
            self.stack.set_visible(true);
            self.view_button.set_visible(true);
        }

        // Restore the reading position once the new rows are allocated.
        let adj = self.scrolled.vadjustment();
        glib::idle_add_local_once(move || adj.set_value(scroll_pos));
    }

    fn rebuild_stats(&self, data: &RangeData) {
        while let Some(child) = self.stats_box.first_child() {
            self.stats_box.remove(&child);
        }
        for (key, ms, color) in [
            ("viewer-stat-work", data.active_work_ms, "success"),
            ("viewer-stat-other", data.active_other_ms, "dim-label"),
            ("viewer-stat-idle", data.idle_ms, "warning"),
            ("viewer-stat-locked", data.locked_ms, "error"),
        ] {
            // Approved look: value stacked over the label, both colored.
            let column = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(4)
                .halign(gtk::Align::Center)
                .build();
            column.append(
                &gtk::Label::builder()
                    .label(fmt_duration(ms))
                    .css_classes(["bold", color])
                    .build(),
            );
            column.append(
                &gtk::Label::builder()
                    .label(t(key))
                    .css_classes([color])
                    .build(),
            );
            self.stats_box.append(&column);
        }
        // Project totals (active time per container) only appear when
        // the log carries project data; otherwise the strip stays empty
        // (the whole project agenda is opt-in).
        let mut totals: std::collections::BTreeMap<Option<String>, i64> =
            std::collections::BTreeMap::new();
        for row in &data.intervals {
            if row.kind == "active" {
                *totals.entry(row.project.clone()).or_insert(0) +=
                    row.end_ms - row.start_ms;
            }
        }
        if totals.keys().any(std::option::Option::is_some) {
            let strip = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(4)
                .valign(gtk::Align::Center)
                .halign(gtk::Align::Center)
                .margin_start(12)
                .build();
            for (project, ms) in &totals {
                let label = match project {
                    Some(name) => format!("{name} {}", fmt_duration(*ms)),
                    None => format!(
                        "{} {}",
                        t("viewer-project-unassigned"),
                        fmt_duration(*ms)
                    ),
                };
                strip.append(
                    &gtk::Label::builder()
                        .label(label)
                        .valign(gtk::Align::Center)
                        .css_classes(["tag-chip"])
                        .build(),
                );
            }
            self.stats_box.append(&strip);
        }
    }

    fn rebuild_records(self: &Rc<Self>, data: &RangeData) {
        self.checks.borrow_mut().clear();
        self.slots.borrow_mut().clear();
        self.notes.borrow_mut().clear();
        self.categories.borrow_mut().clear();
        self.kinds.borrow_mut().clear();
        self.groups.borrow_mut().clear();
        self.times.borrow_mut().clear();
        while let Some(child) = self.records_box.first_child() {
            self.records_box.remove(&child);
        }

        // Cache the per-row lookups for EVERY interval, not only the
        // rendered page: members hidden inside collapsed group rows
        // (beyond the render limit) still drive the aggregate row -
        // its count, day-span chip and menu act on the whole group.
        let shown = data.intervals.len().min(self.render_limit.get());
        for interval in &data.intervals {
            let id = interval.id;
            self.notes.borrow_mut().insert(id, interval.note.clone());
            self.categories
                .borrow_mut()
                .insert(id, interval.category.clone());
            self.kinds.borrow_mut().insert(id, interval.kind.clone());
            self.groups.borrow_mut().insert(id, interval.group_id);
            self.times
                .borrow_mut()
                .insert(id, (interval.start_ms, interval.end_ms));
        }

        // A single-day range already shows its date in the header.
        let single_day =
            self.from.get().is_some() && self.from.get() == self.to.get();
        let mut last_day: Option<NaiveDate> = None;
        let mut list: Option<gtk::ListBox> = None;
        // Grouped members collapse into ONE aggregate row per group,
        // placed at the primary (earliest) member's position; the other
        // members render nothing until the group is dissolved.
        let mut groups_seen: std::collections::HashSet<i64> =
            std::collections::HashSet::new();
        for interval in &data.intervals[..shown] {
            let day = local_date(interval.start_ms);
            let row = if let Some(group_id) = interval.group_id {
                if !groups_seen.insert(group_id) {
                    continue;
                }
                let members: Vec<&db::IntervalRow> = data
                    .intervals
                    .iter()
                    .filter(|r| r.group_id == Some(group_id))
                    .collect();
                self.build_group_row(&members)
            } else {
                self.build_row(interval)
            };
            if last_day != Some(day) {
                if !single_day {
                    self.records_box.append(
                        &gtk::Label::builder()
                            .label(fmt_date(day))
                            .halign(gtk::Align::Start)
                            .margin_top(10)
                            .margin_bottom(6)
                            .css_classes(["bold"])
                            .build(),
                    );
                }
                // One connected boxed list per day.
                let day_list = gtk::ListBox::builder()
                    .selection_mode(gtk::SelectionMode::None)
                    .css_classes(["boxed-list"])
                    .build();
                self.records_box.append(&day_list);
                list = Some(day_list);
                last_day = Some(day);
            }
            let list = list.as_ref().expect("list created above");
            list.append(&row);
        }
        if data.intervals.len() > shown {
            let remaining = data.intervals.len() - shown;
            let more = gtk::Button::builder()
                .label(t_args("viewer-load-more", &[("count", &remaining.to_string())]))
                .css_classes(["flat"])
                .margin_top(6)
                .build();
            {
                let state = self.clone();
                more.connect_clicked(move |_| {
                    state.render_limit.set(state.render_limit.get() + TIMELINE_CAP);
                    state.refresh();
                });
            }
            self.records_box.append(&more);
        }
    }

    fn rebuild_apps(&self, data: &RangeData) {
        while let Some(child) = self.apps_box.first_child() {
            self.apps_box.remove(&child);
        }
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        for (app, category, ms) in &data.app_totals {
            // Category dot before the name (approved design).
            let dot = gtk::Label::builder()
                .label("\u{25cf}")
                .css_classes([if category == "work" { "success" } else { "dim-label" }])
                .build();
            let content = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(8)
                .margin_start(12)
                .margin_end(12)
                .margin_top(8)
                .margin_bottom(8)
                .build();
            content.append(&dot);
            content.append(&gtk::Label::new(Some(app)));
            content.append(
                &gtk::Label::builder()
                    .vexpand(true)
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::Center)
                    .hexpand(true)
                    .label(fmt_duration(*ms))
                    .css_classes(["dim-label"])
                    .build(),
            );
            let row = gtk::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&content)
                .build();
            list.append(&row);
        }
        let group = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        group.append(
            &gtk::Label::builder()
                .label(t("viewer-apps-title"))
                .halign(gtk::Align::Start)
                .css_classes(["bold"])
                .build(),
        );
        group.append(&list);
        self.apps_box.append(&group);
    }

    /// One timeline row, single line: [slot: app icon | check] [time]
    /// [app · title · note ...] [kind icon] [$]. The slot is a Stack with
    /// both children permanently allocated, so the row layout never shifts
    /// when selection mode flips; rows without the work toggle keep an
    /// invisible placeholder so the right column never shifts.
    /// Slot icon: the app icon for active rows; records that are not
    /// from an app (idle/locked) carry the activity kind icon instead.
    fn icon_name_for(&self, kind: &str, app_id: Option<&String>) -> String {
        match kind {
            "idle" => return "night-light-symbolic".to_string(),
            "locked" => return "changes-prevent-symbolic".to_string(),
            _ => {}
        }
        let theme = gtk::IconTheme::for_display(&gtk::prelude::WidgetExt::display(&self.window));
        let mut name = "application-x-executable".to_string();
        if let Some(app) = app_id {
            if theme.has_icon(app) {
                name = app.clone();
            } else {
                let lower = app.to_lowercase();
                if theme.has_icon(&lower) {
                    name = lower;
                }
            }
        }
        name
    }

    fn build_row(self: &Rc<Self>, interval: &db::IntervalRow) -> gtk::ListBoxRow {
        let id = interval.id;
        self.notes.borrow_mut().insert(id, interval.note.clone());
        self.categories
            .borrow_mut()
            .insert(id, interval.category.clone());
        self.kinds.borrow_mut().insert(id, interval.kind.clone());
        self.groups.borrow_mut().insert(id, interval.group_id);
        self.times
            .borrow_mut()
            .insert(id, (interval.start_ms, interval.end_ms));

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .margin_start(12)
            .margin_end(8)
            .margin_top(10)
            .margin_bottom(10)
            .valign(gtk::Align::Center)
            .build();

        // Left slot: app icon in normal mode, checkbox in selection mode.
        // The Stack keeps both children realized, so switching modes never
        // reallocates the row (the old hide/show checkboxes rendering
        // glitch came from exactly that).
        let check = gtk::CheckButton::new();
        check.set_valign(gtk::Align::Center);
        {
            let state = self.clone();
            check.connect_toggled(move |check2| {
                let active = check2.is_active();
                if active {
                    state.selected.borrow_mut().insert(id);
                } else {
                    state.selected.borrow_mut().remove(&id);
                }
                state.update_batch_count();
            });
        }
        let icon_name = self.icon_name_for(&interval.kind, interval.app_id.as_ref());
        let app_icon = gtk::Image::builder()
            .icon_name(&icon_name)
            .pixel_size(16)
            .valign(gtk::Align::Center)
            .build();
        let slot = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::None)
            .valign(gtk::Align::Center)
            .build();
        slot.add_named(&app_icon, Some("icon"));
        slot.add_named(&check, Some("check"));
        slot.set_visible_child_name(if self.selecting.get() { "check" } else { "icon" });
        content.append(&slot);
        self.checks.borrow_mut().insert(id, check);
        self.slots.borrow_mut().insert(id, slot);

        // 2x2 grid (time over the app name, title over the note), so the
        // first line of both columns sits on the same level:
        //     time      | title
        //     app name  | note
        let grid = gtk::Grid::builder()
            .column_spacing(8)
            .row_spacing(2)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();

        let time_label = gtk::Label::builder()
            .label(format!(
                "{} – {}",
                fmt_clock(interval.start_ms),
                fmt_clock(interval.end_ms)
            ))
            .halign(gtk::Align::Start)
            .build();
        grid.attach(&time_label, 0, 0, 1, 1);

        // App display name: reverse-DNS ids collapse to their last
        // segment (org.gnome.Nautilus -> Nautilus).
        let app_display = interval
            .app_id
            .as_deref()
            .map(|app| app.rsplit('.').next().unwrap_or(app).to_string());
        if let Some(app) = &app_display {
            grid.attach(
                &gtk::Label::builder()
                    .label(app)
                    .halign(gtk::Align::Start)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["caption", "dim-label"])
                    .build(),
                0,
                1,
                1,
                1,
            );
        }

        // Title cell: the window title for active rows; session-level
        // rows (idle/locked) have no window, so the kind itself takes
        // the title spot.
        let title_label = if interval.kind == "active" {
            interval.title.as_ref().map(|title| {
                gtk::Label::builder()
                    .label(title)
                    .halign(gtk::Align::Start)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["dim-label"])
                    .build()
            })
        } else {
            Some(
                gtk::Label::builder()
                    .label(t(&format!("viewer-kind-{}", interval.kind)).as_str())
                    .halign(gtk::Align::Start)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["dim-label"])
                    .build(),
            )
        };
        if let Some(title) = &title_label {
            grid.attach(title, 1, 0, 1, 1);
        }

        // Second line is `{tag1} {tag2} {tag3} {description}`: chips
        // share the description line, so a tagged row keeps its height.
        let desc_line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(4)
            .valign(gtk::Align::Center)
            .build();
        for tag in &interval.tags {
            desc_line.append(
                &gtk::Label::builder()
                    .label(tag)
                    .valign(gtk::Align::Center)
                    .css_classes(["tag-chip"])
                    .build(),
            );
        }
        if let Some(project) = &interval.project {
            desc_line.append(
                &gtk::Label::builder()
                    .label(project)
                    .tooltip_text(t("viewer-project-chip-tip"))
                    .valign(gtk::Align::Center)
                    .css_classes(["tag-chip", "bold"])
                    .build(),
            );
        }
        if let Some(note) = &interval.note {
            desc_line.append(
                &gtk::Label::builder()
                    .label(note)
                    .halign(gtk::Align::Start)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .valign(gtk::Align::Center)
                    .css_classes(["caption", "dim-label"])
                    .build(),
            );
        }
        if !interval.tags.is_empty()
            || interval.note.is_some()
            || interval.project.is_some()
        {
            grid.attach(&desc_line, 1, 1, 1, 1);
        }

        content.append(&grid);

        // Work/other toggle at the right edge: square, on = work, off =
        // other. Rows without a category keep an invisible placeholder so
        // the icons of all rows line up. The theme has no currency glyph,
        // so the dollar is text.
        let work_toggle = if interval.kind == "active" {
            let toggle = gtk::ToggleButton::builder()
                .label("$")
                .tooltip_text(t("viewer-note-work-toggle").as_str())
                .active(interval.category == "work")
                .css_classes(["work-toggle"])
                .valign(gtk::Align::Center)
                .build();
            toggle.set_cursor_from_name(Some("default"));
            {
                let state = self.clone();
                toggle.connect_toggled(move |btn| {
                    let category = if btn.is_active() { "work" } else { "other" };
                    if db::set_category(id, category).is_ok() {
                        state.mutate_finished();
                    }
                });
            }
            content.append(&toggle);
            Some(toggle)
        } else {
            let placeholder = gtk::ToggleButton::builder()
                .label("$")
                .css_classes(["work-toggle"])
                .sensitive(false)
                .opacity(0.0)
                .valign(gtk::Align::Center)
                .build();
            content.append(&placeholder);
            None
        };

        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .selectable(false)
            .child(&content)
            .build();
        if interval.group_id.is_some() {
            row.add_css_class("grouped");
        }

        // Context-menu cursor (pointer is reserved for hyperlinks).
        row.set_cursor_from_name(Some("context-menu"));

        // Right-click context menu over the WHOLE row: the same actions
        // as the batch bar, scoped to this interval.
        {
            let state = self.clone();
            let row_weak = row.downgrade();
            let info = RowMenuInfo {
                id,
                kind: interval.kind.clone(),
                category: interval.category.clone(),
                has_note: interval.note.is_some(),
                group_members: None,
            };
            let menu_click = gtk::GestureClick::new();
            menu_click.set_button(gdk::BUTTON_SECONDARY);
            menu_click.connect_pressed(move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                // Weak: the controller lives on the row, so a strong
                // capture here would be a reference cycle and leak the
                // whole row subtree on every rebuild.
                let Some(row2) = row_weak.upgrade() else { return };
                state.open_row_menu(row2.upcast_ref::<gtk::Widget>(), &info, x, y);
            });
            row.add_controller(menu_click);
        }

        // Primary click anywhere on the row selects/deselects; presses on
        // the checkbox and the work toggle belong to those widgets.
        {
            let state = self.clone();
            let row_weak = row.downgrade();
            let check_weak = self
                .checks
                .borrow()
                .get(&id)
                .map(gtk::CheckButton::downgrade);
            let toggle_weak = work_toggle.as_ref().map(gtk::ToggleButton::downgrade);
            let click = gtk::GestureClick::new();
            click.set_button(gdk::BUTTON_PRIMARY);
            click.connect_pressed(move |gesture, _, x, y| {
                // Geometry hit-test: pick() breaks under display scaling.
                // The checkbox only owns clicks in selection mode (the
                // stack shows the app icon otherwise).
                let Some(row2) = row_weak.upgrade() else { return };
                let check2 = check_weak.as_ref().and_then(glib::WeakRef::upgrade);
                let on_check = state.selecting.get()
                    && check2.is_some_and(|check2| {
                        row_point_in(check2.upcast_ref::<gtk::Widget>(), row2.upcast_ref::<gtk::Widget>(), x, y)
                    });
                let on_toggle = toggle_weak
                    .as_ref()
                    .and_then(glib::WeakRef::upgrade)
                    .is_some_and(|toggle| {
                        row_point_in(toggle.upcast_ref::<gtk::Widget>(), row2.upcast_ref::<gtk::Widget>(), x, y)
                    });
                if on_check || on_toggle {
                    return;
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
                state.toggle_row(id);
            });
            row.add_controller(click);
        }

        // Hover highlight.
        let motion = gtk::EventControllerMotion::new();
        {
            let row_weak = row.downgrade();
            motion.connect_enter(move |_, _, _| {
                if let Some(row2) = row_weak.upgrade() {
                    row2.add_css_class("row-hover");
                }
            });
            let row_weak = row.downgrade();
            motion.connect_leave(move |_| {
                if let Some(row2) = row_weak.upgrade() {
                    row2.remove_css_class("row-hover");
                }
            });
            row.add_controller(motion);
        }

        row
    }

    /// Build the aggregate row representing one group: span of all
    /// members, primary (earliest) member's app/title/note, member count
    /// chip and the union of member tags. Selecting the row selects every
    /// member; the context menu acts on the member ids and offers
    /// ungrouping.
    fn build_group_row(self: &Rc<Self>, members: &[&db::IntervalRow]) -> gtk::ListBoxRow {
        let ids: Vec<i64> = members.iter().map(|r| r.id).collect();
        let primary = members
            .iter()
            .min_by_key(|r| (r.start_ms, r.id))
            .expect("group with members");
        let start = members.iter().map(|r| r.start_ms).min().unwrap_or(0);
        let end = members.iter().map(|r| r.end_ms).max().unwrap_or(0);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .margin_start(12)
            .margin_end(8)
            .margin_top(10)
            .margin_bottom(10)
            .valign(gtk::Align::Center)
            .build();

        let check = gtk::CheckButton::new();
        check.set_valign(gtk::Align::Center);
        {
            let state = self.clone();
            let ids = ids.clone();
            check.connect_toggled(move |btn| {
                state.set_members_selected(&ids, btn.is_active());
            });
        }
        let icon_name =
            self.icon_name_for(&primary.kind, primary.app_id.as_ref());
        let app_icon = gtk::Image::builder()
            .icon_name(&icon_name)
            .pixel_size(16)
            .valign(gtk::Align::Center)
            .build();
        let slot = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::None)
            .valign(gtk::Align::Center)
            .build();
        slot.add_named(&app_icon, Some("icon"));
        slot.add_named(&check, Some("check"));
        slot.set_visible_child_name(if self.selecting.get() { "check" } else { "icon" });
        content.append(&slot);
        // One widget under every member id: slot flips and uncheck-all
        // sweeps reach the aggregate row through any of them.
        for id in &ids {
            self.checks.borrow_mut().insert(*id, check.clone());
            self.slots.borrow_mut().insert(*id, slot.clone());
        }

        let grid = gtk::Grid::builder()
            .column_spacing(8)
            .row_spacing(2)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        grid.attach(
            &gtk::Label::builder()
                .label(format!("{} – {}", fmt_clock(start), fmt_clock(end)))
                .halign(gtk::Align::Start)
                .build(),
            0,
            0,
            1,
            1,
        );
        if let Some(app) = primary
            .app_id
            .as_deref()
            .map(|app| app.rsplit('.').next().unwrap_or(app).to_string())
        {
            grid.attach(
                &gtk::Label::builder()
                    .label(app)
                    .halign(gtk::Align::Start)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["caption", "dim-label"])
                    .build(),
                0,
                1,
                1,
                1,
            );
        }
        let title_label = if primary.kind == "active" {
            primary.title.as_ref().map(|title| {
                gtk::Label::builder()
                    .label(title)
                    .halign(gtk::Align::Start)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["dim-label"])
                    .build()
            })
        } else {
            Some(
                gtk::Label::builder()
                    .label(t(&format!("viewer-kind-{}", primary.kind)).as_str())
                    .halign(gtk::Align::Start)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["dim-label"])
                    .build(),
            )
        };
        if let Some(title) = &title_label {
            grid.attach(title, 1, 0, 1, 1);
        }

        // Description line: member count chip, tag union, primary note.
        let desc_line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(4)
            .valign(gtk::Align::Center)
            .build();
        desc_line.append(
            &gtk::Label::builder()
                .label(format!("{}×", members.len()))
                .valign(gtk::Align::Center)
                .css_classes(["tag-chip"])
                .build(),
        );
        // Groups may span days: the aggregate renders in the primary's
        // day, so a chip tells how many days the members cover.
        let day_count: usize = members
            .iter()
            .map(|row| local_date(row.start_ms))
            .collect::<HashSet<_>>()
            .len();
        if day_count > 1 {
            desc_line.append(
                &gtk::Label::builder()
                    .label(t_args(
                        "viewer-group-days",
                        &[("count", &day_count.to_string())],
                    ))
                    .valign(gtk::Align::Center)
                    .css_classes(["tag-chip"])
                    .build(),
            );
        }
        let mut tags: Vec<String> = members
            .iter()
            .flat_map(|r| r.tags.iter().cloned())
            .collect();
        tags.sort();
        tags.dedup();
        for tag in &tags {
            desc_line.append(
                &gtk::Label::builder()
                    .label(tag)
                    .valign(gtk::Align::Center)
                    .css_classes(["tag-chip"])
                    .build(),
            );
        }
        if let Some(project) = &primary.project {
            desc_line.append(
                &gtk::Label::builder()
                    .label(project)
                    .tooltip_text(t("viewer-project-chip-tip"))
                    .valign(gtk::Align::Center)
                    .css_classes(["tag-chip", "bold"])
                    .build(),
            );
        }
        if let Some(note) = &primary.note {
            desc_line.append(
                &gtk::Label::builder()
                    .label(note)
                    .halign(gtk::Align::Start)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .valign(gtk::Align::Center)
                    .css_classes(["caption", "dim-label"])
                    .build(),
            );
        }
        grid.attach(&desc_line, 1, 1, 1, 1);
        content.append(&grid);

        // Work toggle only when every member is active with one category;
        // toggling reclassifies the whole group.
        let uniform_category = members.iter().all(|r| r.category == members[0].category);
        if members.iter().all(|r| r.kind == "active") && uniform_category {
            let toggle = gtk::ToggleButton::builder()
                .label("$")
                .tooltip_text(t("viewer-note-work-toggle").as_str())
                .active(primary.category == "work")
                .css_classes(["work-toggle"])
                .valign(gtk::Align::Center)
                .build();
            toggle.set_cursor_from_name(Some("default"));
            {
                let state = self.clone();
                let ids = ids.clone();
                toggle.connect_toggled(move |btn| {
                    let category = if btn.is_active() { "work" } else { "other" };
                    if db::set_category_many(&ids, category).is_ok() {
                        state.mutate_finished();
                    }
                });
            }
            content.append(&toggle);
        } else {
            let placeholder = gtk::ToggleButton::builder()
                .label("$")
                .css_classes(["work-toggle"])
                .sensitive(false)
                .opacity(0.0)
                .valign(gtk::Align::Center)
                .build();
            content.append(&placeholder);
        }

        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .selectable(false)
            .child(&content)
            .build();
        row.add_css_class("grouped");

        {
            let state = self.clone();
            let row_weak = row.downgrade();
            let info = RowMenuInfo {
                id: primary.id,
                kind: primary.kind.clone(),
                category: primary.category.clone(),
                has_note: primary.note.is_some(),
                group_members: Some(ids.clone()),
            };
            let menu_click = gtk::GestureClick::new();
            menu_click.set_button(gdk::BUTTON_SECONDARY);
            menu_click.connect_pressed(move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let Some(row2) = row_weak.upgrade() else { return };
                state.open_row_menu(row2.upcast_ref::<gtk::Widget>(), &info, x, y);
            });
            row.add_controller(menu_click);
        }

        // Primary click selects/deselects every member at once.
        {
            let state = self.clone();
            let row_weak = row.downgrade();
            let check_weak = check.downgrade();
            let ids = ids.clone();
            let click = gtk::GestureClick::new();
            click.set_button(gdk::BUTTON_PRIMARY);
            click.connect_pressed(move |gesture, _, x, y| {
                let Some(row2) = row_weak.upgrade() else { return };
                let on_check = state.selecting.get()
                    && check_weak.upgrade().is_some_and(|check2| {
                        row_point_in(
                            check2.upcast_ref::<gtk::Widget>(),
                            row2.upcast_ref::<gtk::Widget>(),
                            x,
                            y,
                        )
                    });
                if on_check {
                    return;
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let all_selected = ids
                    .iter()
                    .all(|id| state.selected.borrow().contains(id));
                state.set_members_selected(&ids, !all_selected);
            });
            row.add_controller(click);
        }

        // Hover highlight.
        let motion = gtk::EventControllerMotion::new();
        {
            let row_weak = row.downgrade();
            motion.connect_enter(move |_, _, _| {
                if let Some(row2) = row_weak.upgrade() {
                    row2.add_css_class("row-hover");
                }
            });
            let row_weak = row.downgrade();
            motion.connect_leave(move |_| {
                if let Some(row2) = row_weak.upgrade() {
                    row2.remove_css_class("row-hover");
                }
            });
            row.add_controller(motion);
        }

        row
    }

    /// Select or deselect a whole group's members at once.
    fn set_members_selected(&self, members: &[i64], selected_now: bool) {
        if selected_now {
            self.selecting.set(true);
        }
        for slot in self.slots.borrow().values() {
            slot.set_visible_child_name(if selected_now { "check" } else { "icon" });
        }
        {
            let mut sel = self.selected.borrow_mut();
            for id in members {
                if selected_now {
                    sel.insert(*id);
                } else {
                    sel.remove(id);
                }
            }
        }
        self.update_batch_count();
    }

    /// Right-click menu for one row: the batch actions scoped to a single
    /// interval. Category actions only exist for active intervals and the
    /// one matching the current category is omitted.
    fn open_row_menu(
        self: &Rc<Self>,
        parent: &gtk::Widget,
        info: &RowMenuInfo,
        x: f64,
        y: f64,
    ) {
        let id = info.id;
        let (kind, category, has_note) = (&info.kind, &info.category, info.has_note);
        let is_group_row = info.group_members.is_some();
        let popover = gtk::Popover::new();
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(8)
            .margin_end(8)
            .build();

        // More than one row selected: mirror the batch menu — the same
        // actions, applied to every selected interval. The same no-op
        // hiding applies: a category action that would change nothing on
        // every picked row is left out.
        let multi_ids = if let Some(members) = &info.group_members {
            Some(members.clone())
        } else if self.selecting.get() {
            let ids = self.selected_ids();
            (ids.len() > 1).then_some(ids)
        } else {
            None
        };
        let single = multi_ids.is_none();
        if let Some(ids) = multi_ids {
            let categories = self.categories.borrow();
            let all = |wanted: &str| {
                ids.iter()
                    .all(|id| categories.get(id).map(String::as_str) == Some(wanted))
            };
            let show_work = !all("work");
            let show_other = !all("other");
            drop(categories);

            if show_work {
                let work = gtk::Button::builder()
                    .label(t("viewer-batch-work"))
                    .css_classes(["flat"])
                    .build();
                {
                    let state = self.clone();
                    let popover = popover.clone();
                    let ids = ids.clone();
                    work.connect_clicked(move |_| {
                        popover.popdown();
                        if db::set_category_many(&ids, "work").is_ok() {
                            state.mutate_finished();
                        }
                    });
                }
                container.append(&work);
            }
            if show_other {
                let other = gtk::Button::builder()
                    .label(t("viewer-batch-other"))
                    .css_classes(["flat"])
                    .build();
                {
                    let state = self.clone();
                    let popover = popover.clone();
                    let ids = ids.clone();
                    other.connect_clicked(move |_| {
                        popover.popdown();
                        if db::set_category_many(&ids, "other").is_ok() {
                            state.mutate_finished();
                        }
                    });
                }
                container.append(&other);
            }

            let note = gtk::Button::builder()
                .label(t("viewer-note-title"))
                .css_classes(["flat"])
                .build();
            {
                let state = self.clone();
                let popover = popover.clone();
                let ids = ids.clone();
                note.connect_clicked(move |_| {
                    popover.popdown();
                    state.open_note_editor(ids.clone());
                });
            }
            let project = gtk::Button::builder()
                .label(t("viewer-batch-project"))
                .css_classes(["flat"])
                .build();
            {
                let state = self.clone();
                let popover = popover.clone();
                let ids = ids.clone();
                project.connect_clicked(move |_| {
                    popover.popdown();
                    state.open_project_editor(ids.clone());
                });
            }
            container.append(&project);
            container.append(&note);

            let tags = gtk::Button::builder()
                .label(t("viewer-tags-edit"))
                .css_classes(["flat"])
                .build();
            {
                let state = self.clone();
                let popover = popover.clone();
                let ids = ids.clone();
                tags.connect_clicked(move |_| {
                    popover.popdown();
                    state.open_tag_editor(ids.clone());
                });
            }
            container.append(&tags);

            // Group marks the picked rows as one reversible block
            // (nothing is merged); ungroup dissolves that block again.
            // A group row is already a block: it offers ungrouping only,
            // and grouping refuses members of existing groups (no
            // overlaps).
            let none_grouped = !is_group_row && {
                let groups = self.groups.borrow();
                ids.iter()
                    .all(|id| groups.get(id).copied().flatten().is_none())
            };
            if none_grouped {
                let group = gtk::Button::builder()
                    .label(t("viewer-group"))
                    .css_classes(["flat"])
                    .build();
                {
                    let state = self.clone();
                    let popover = popover.clone();
                    let ids = ids.clone();
                    group.connect_clicked(move |_| {
                        popover.popdown();
                        if db::group_intervals(&ids).is_ok() {
                            state.mutate_finished();
                        }
                    });
                }
                container.append(&group);
            }

            let all_in_one = is_group_row || {
                let groups = self.groups.borrow();
                let first = groups.get(&ids[0]).copied().flatten();
                first
                    .map(|want| {
                        ids.iter().all(|id| groups.get(id).copied().flatten() == Some(want))
                    })
                    .unwrap_or(false)
            };
            if all_in_one {
                let ungroup = gtk::Button::builder()
                    .label(t("viewer-ungroup"))
                    .css_classes(["flat"])
                    .build();
                {
                    let state = self.clone();
                    let popover = popover.clone();
                    let ids = ids.clone();
                    ungroup.connect_clicked(move |_| {
                        popover.popdown();
                        if db::ungroup_intervals(&ids).is_ok() {
                            state.mutate_finished();
                        }
                    });
                }
                container.append(&ungroup);
            }

            let delete = gtk::Button::builder()
                .label(t("viewer-row-delete-many"))
                .css_classes(["flat", "destructive-action"])
                .build();
            {
                let state = self.clone();
                let popover = popover.clone();
                let ids = ids.clone();
                delete.connect_clicked(move |_| {
                    popover.popdown();
                    let snapshot = db::fetch_full(&ids);
                    if db::delete_many(&ids).is_ok() {
                        state.push_undo(UndoAction::Delete(snapshot));
                        state.mutate_finished();
                    }
                });
            }
            container.append(&delete);
        }
        if single && *kind == *"active" {
            if category != "work" {
                let work = gtk::Button::builder()
                    .label(t("viewer-batch-work"))
                    .css_classes(["flat"])
                    .build();
                {
                    let state = self.clone();
                    let popover = popover.clone();
                    work.connect_clicked(move |_| {
                        popover.popdown();
                        if db::set_category(id, "work").is_ok() {
                            state.refresh();
                        }
                    });
                }
                container.append(&work);
            }
            if category != "other" {
                let other = gtk::Button::builder()
                    .label(t("viewer-batch-other"))
                    .css_classes(["flat"])
                    .build();
                {
                    let state = self.clone();
                    let popover = popover.clone();
                    other.connect_clicked(move |_| {
                        popover.popdown();
                        if db::set_category(id, "other").is_ok() {
                            state.refresh();
                        }
                    });
                }
                container.append(&other);
            }
        }

        // Batch "Projekt…" editor: assign/rename the project container on
        // the whole selection (parity with the single-row menu).
        let project = gtk::Button::builder()
            .label(t("viewer-batch-project"))
            .css_classes(["flat"])
            .build();
        {
            let state = self.clone();
            let popover = popover.clone();
            let ids = self.selected_ids();
            project.connect_clicked(move |_| {
                popover.popdown();
                state.open_project_editor(ids.clone());
            });
        }
        container.append(&project);

        if single {
        let note = gtk::Button::builder()
            .label(if has_note {
                t("viewer-note-edit")
            } else {
                t("viewer-note-add")
            })
            .css_classes(["flat"])
            .build();
        {
            let state = self.clone();
            let popover = popover.clone();
            note.connect_clicked(move |_| {
                popover.popdown();
                state.open_note_editor(vec![id]);
            });
        }
        container.append(&note);

        let tags = gtk::Button::builder()
            .label(t("viewer-tags-edit"))
            .css_classes(["flat"])
            .build();
        {
            let state = self.clone();
            let popover = popover.clone();
            tags.connect_clicked(move |_| {
                popover.popdown();
                state.open_tag_editor(vec![id]);
            });
        }
        container.append(&tags);

        let split = gtk::Button::builder()
            .label(t("viewer-split"))
            .css_classes(["flat"])
            .build();
        {
            let state = self.clone();
            let popover = popover.clone();
            split.connect_clicked(move |_| {
                popover.popdown();
                state.open_split_dialog(id);
            });
        }
        container.append(&split);

        let edit_times = gtk::Button::builder()
            .label(t("viewer-edit-times"))
            .css_classes(["flat"])
            .build();
        {
            let state = self.clone();
            let popover = popover.clone();
            edit_times.connect_clicked(move |_| {
                popover.popdown();
                state.open_edit_times_dialog(id);
            });
        }
        container.append(&edit_times);

        let delete = gtk::Button::builder()
            .label(t("viewer-row-delete"))
            .css_classes(["flat", "destructive-action"])
            .build();
        {
            let state = self.clone();
            let popover = popover.clone();
            delete.connect_clicked(move |_| {
                popover.popdown();
                let snapshot = db::fetch_full(&[id]);
                if db::delete_interval(id).unwrap_or(false) {
                    state.push_undo(UndoAction::Delete(snapshot));
                    // A selected row disappearing updates the selection.
                    state.selected.borrow_mut().remove(&id);
                    state.update_batch_count();
                    state.refresh();
                }
            });
        }
        container.append(&delete);
        }

        popover.set_child(Some(&container));
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.set_parent(parent);
        {
            let popover2 = popover.clone();
            popover.connect_closed(move |_| {
                popover2.unparent();
            });
        }
        popover.popup();
    }

    /// Open the note editor for the given intervals. The text is applied
    /// to every id (batch note editing); an empty text clears the notes.
    /// Batch project assignment (F3): pick a project container or
    /// clear the assignment. Undo restores the previous values.
    fn open_project_editor(self: &Rc<Self>, ids: Vec<i64>) {
        if ids.is_empty() {
            return;
        }
        let projects = db::distinct_projects();
        // Current common value (prefill): only when ALL rows agree.
        let current = {
            let rows = self.last_intervals.borrow();
            let values: Vec<Option<&String>> = ids
                .iter()
                .map(|id| {
                    rows.iter()
                        .find(|r| &r.id == id)
                        .and_then(|r| r.project.as_ref())
                })
                .collect();
            if !values.is_empty() && values.iter().all(|p| *p == values[0]) {
                values[0].cloned()
            } else {
                None
            }
        };

        let editor = adw::Window::builder()
            .title(t("viewer-project-editor-title"))
            .modal(true)
            .transient_for(&self.window)
            .default_width(420)
            .default_height(320)
            .build();

        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();

        // Radio group: No project | existing projects; a typed name wins.
        let group = gtk::CheckButton::with_label(&t("viewer-project-clear"));
        list.append(&group);
        let mut radios: Vec<(String, gtk::CheckButton)> = Vec::new();
        for name in &projects {
            let radio = gtk::CheckButton::with_label(name);
            radio.set_group(Some(&group));
            radio.set_active(current.as_deref() == Some(name.as_str()));
            list.append(&radio);
            radios.push((name.clone(), radio));
        }
        group.set_active(current.is_none() && !projects.is_empty());

        let entry = adw::EntryRow::builder()
            .title(t("viewer-project-new"))
            .build();
        entry.set_margin_top(8);
        list.append(&entry);

        // Free-form labels must stay config-compatible: a name that
        // `waft project run` would reject would create phantom funnel
        // entries that can never become real containers. The entry is
        // optional (radios carry the existing projects); when filled it
        // must pass the shared validator, and Save stays disabled until
        // it does.
        let entry_error = gtk::Label::builder()
            .label(t("viewer-project-label-invalid"))
            .css_classes(["error", "caption"])
            .visible(false)
            .wrap(true)
            .build();
        list.append(&entry_error);
        let save = gtk::Button::builder()
            .label(t("viewer-project-save"))
            .css_classes(["pill"])
            .margin_top(10)
            .build();
        list.append(&save);
        {
            let entry_error = entry_error.clone();
            let save_for_validate = save.clone();
            let revalidate = move |entry: &adw::EntryRow| {
                let typed = entry.text().trim().to_string();
                let valid = typed.is_empty()
                    || waft_config::validate_project_name(&typed).is_ok();
                entry_error.set_visible(!valid);
                save_for_validate.set_sensitive(valid);
            };
            entry.connect_changed(revalidate.clone());
            // Initial state: empty entry is valid.
            revalidate(&entry);
        }

        let header = gtk::HeaderBar::new();
        header.set_title_widget(Some(&gtk::Label::new(Some(&t(
            "viewer-project-editor-title",
        )))));
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(list.upcast_ref::<gtk::Widget>())
            .vexpand(true)
            .build();
        toolbar.set_content(Some(&scroll));
        editor.set_content(Some(&toolbar));

        {
            let state = self.clone();
            let editor2 = editor.clone();
            save.connect_clicked(move |_| {
                let typed = entry.text().trim().to_string();
                if !typed.is_empty()
                    && waft_config::validate_project_name(&typed).is_err()
                {
                    // Sensitivity should already block this; belt and
                    // braces against programmatic activation.
                    return;
                }
                let project = if !typed.is_empty() {
                    Some(typed)
                } else {
                    radios
                        .iter()
                        .find(|(_, radio)| radio.is_active())
                        .map(|(name, _)| name.clone())
                };
                let value = project.clone();
                // Snapshot for undo: previous values of every touched row.
                let previous: Vec<(i64, Option<String>)> = state
                    .last_intervals
                    .borrow()
                    .iter()
                    .filter(|r| ids.contains(&r.id))
                    .map(|r| (r.id, r.project.clone()))
                    .collect();
                editor2.close();
                if db::set_project_many(&ids, value.as_deref()).is_ok() {
                    state.push_undo(UndoAction::Project(previous));
                    state.mutate_finished();
                }
            });
        }

        editor.present();
    }

    fn open_note_editor(self: &Rc<Self>, ids: Vec<i64>) {
        if ids.is_empty() {
            return;
        }
        let editor = adw::Window::builder()
            .title(t("viewer-note-title"))
            .modal(true)
            .transient_for(&self.window)
            .default_width(420)
            .default_height(220)
            .build();

        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(12)
            .right_margin(12)
            .top_margin(12)
            .bottom_margin(12)
            .accepts_tab(false)
            .build();
        // Prefill only when exactly one row is picked and it has a note;
        // a batch editor starts empty so every row gets the same text.
        if let [id] = ids.as_slice() {
            let note = self.notes.borrow().get(id).cloned().flatten();
            if let Some(note) = note {
                text.buffer().set_text(&note);
            }
        }

        let save = gtk::Button::builder().label(t("viewer-note-save")).build();
        let header = gtk::HeaderBar::new();
        header.set_title_widget(Some(&gtk::Label::new(Some(&t("viewer-note-title")))));
        header.pack_start(&save);

        let editor_toolbar = adw::ToolbarView::new();
        editor_toolbar.add_top_bar(&header);
        let editor_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(text.upcast_ref::<gtk::Widget>())
            .vexpand(true)
            .build();
        editor_toolbar.set_content(Some(&editor_scroll));
        editor.set_content(Some(&editor_toolbar));

        {
            let state = self.clone();
            let buffer = text.buffer();
            let editor2 = editor.clone();
            save.connect_clicked(move |_| {
                let (start, end) = buffer.bounds();
                let entered = buffer.text(&start, &end, true).trim().to_string();
                let note = if entered.is_empty() { None } else { Some(entered) };
                let applied = db::set_note_many(&ids, note.as_deref()).is_ok();
                editor2.close();
                if applied {
                    state.refresh();
                }
            });
        }

        text.grab_focus();
        editor.present();
    }

    /// Open the tag editor for the given intervals. The checked set is
    /// applied to every id on Apply (batch semantics mirror the note
    /// editor: every row ends with the same set). Tags are global and
    /// unique, so the same tag rows are reused across entries.
    fn open_tag_editor(self: &Rc<Self>, ids: Vec<i64>) {
        if ids.is_empty() {
            return;
        }
        // Pending set: the row's tags, or for a batch the tags common to
        // ALL picked rows (the intersection, like a batch note prefill).
        let mut current: Vec<String> = match ids.as_slice() {
            [id] => db::tags_for_interval(*id),
            _ => {
                let mut common = db::tags_for_interval(ids[0]);
                for id in &ids[1..] {
                    let own = db::tags_for_interval(*id);
                    common.retain(|tag| own.contains(tag));
                }
                common
            }
        };
        current.sort();

        let editor = adw::Window::builder()
            .title(t("viewer-tags-title"))
            .modal(true)
            .transient_for(&self.window)
            .default_width(420)
            .default_height(360)
            .build();

        let set: std::rc::Rc<std::cell::RefCell<std::collections::BTreeSet<String>>> =
            std::rc::Rc::new(std::cell::RefCell::new(current.iter().cloned().collect()));

        // Existing tags as toggle chips (most used first). Toggling only
        // edits the pending set; nothing is written until Apply.
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(4)
            .column_spacing(6)
            .row_spacing(6)
            .hexpand(true)
            .build();
        // Chip factory shared by the existing tags and the entry-added
        // ones; every chip carries the right-click management menu.
        let make_chip: std::rc::Rc<dyn Fn(&str) -> gtk::ToggleButton> = {
            let set = set.clone();
            let flow = flow.clone();
            let state = self.clone();
            std::rc::Rc::new(move |name: &str| {
                make_tag_chip(name, &set, &flow, &state)
            })
        };
        for name in db::list_tags() {
            flow.append(&make_chip(&name));
        }

        // New tag: trimmed, deduplicated against the pending set; the tag
        // row itself is only created on Apply.
        let entry = adw::EntryRow::builder()
            .title(t("viewer-tags-add"))
            .show_apply_button(true)
            .build();
        let add: std::rc::Rc<dyn Fn(&adw::EntryRow)> = {
            let set = set.clone();
            let flow = flow.clone();
            let make_chip = make_chip.clone();
            std::rc::Rc::new(move |entry: &adw::EntryRow| {
                let name = entry.text().trim().to_string();
                if name.is_empty() {
                    return;
                }
                entry.set_text("");
                if !set.borrow_mut().insert(name.clone()) {
                    return;
                }
                flow.append(&make_chip(&name));
            })
        };
        {
            let add = add.clone();
            let entry2 = entry.clone();
            entry.connect_activate(move |_| add(&entry2));
        }
        {
            let add = add.clone();
            let entry2 = entry.clone();
            entry.connect_apply(move |_| add(&entry2));
        }

        let apply = gtk::Button::builder().label(t("viewer-apply")).build();
        let header = gtk::HeaderBar::new();
        header.set_title_widget(Some(&gtk::Label::new(Some(&t("viewer-tags-title")))));
        header.pack_start(&apply);

        {
            let state = self.clone();
            let set = set.clone();
            let editor2 = editor.clone();
            apply.connect_clicked(move |_| {
                let names: Vec<String> = set.borrow().iter().cloned().collect();
                let applied = db::set_tags_many(&ids, &names).is_ok();
                editor2.close();
                if applied {
                    state.refresh();
                }
            });
        }

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&flow);
        content.append(&entry);

        let editor_toolbar = adw::ToolbarView::new();
        editor_toolbar.add_top_bar(&header);
        let editor_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .vexpand(true)
            .build();
        editor_toolbar.set_content(Some(&editor_scroll));
        editor.set_content(Some(&editor_toolbar));
        editor.present();
    }

    /// Open the split dialog for one interval: a time entry prefilled
    /// with the midpoint; confirming cuts the entry at that wall-clock
    /// time into two rows.
    fn open_split_dialog(self: &Rc<Self>, id: i64) {
        let Some((start_ms, end_ms)) = self.times.borrow().get(&id).copied() else {
            return;
        };
        let editor = adw::Window::builder()
            .title(t("viewer-split-title"))
            .modal(true)
            .transient_for(&self.window)
            .default_width(380)
            .default_height(160)
            .build();

        // Midpoint prefill in the local wall clock; the entry accepts
        // HH:MM and HH:MM:SS.
        let mid = (start_ms + end_ms) / 2;
        let entry = adw::EntryRow::builder()
            .title(t("viewer-split-at"))
            .text(fmt_clock(mid))
            .show_apply_button(true)
            .build();

        let apply = gtk::Button::builder().label(t("viewer-split-apply")).build();
        let header = gtk::HeaderBar::new();
        header.set_title_widget(Some(&gtk::Label::new(Some(&t("viewer-split-title")))));
        header.pack_start(&apply);

        let do_split: std::rc::Rc<dyn Fn()> = {
            let state = self.clone();
            let entry = entry.clone();
            let editor2 = editor.clone();
            std::rc::Rc::new(move || {
                let text = entry.text().trim().to_string();
                entry.remove_css_class("error");
                let parsed = (|| -> Option<i64> {
                    for format in ["%H:%M:%S", "%H:%M"] {
                        if let Ok(t) = chrono::NaiveTime::parse_from_str(&text, format) {
                            // The cut keeps the interval's start DAY in
                            // local wall-clock terms.
                            return Some(local_day_ms(local_date(start_ms), t));
                        }
                    }
                    None
                })();
                let Some(at_ms) = parsed else {
                    entry.add_css_class("error");
                    return;
                };
                if at_ms <= start_ms || at_ms >= end_ms {
                    entry.add_css_class("error");
                    return;
                }
                if let Ok(new_id) = db::split_interval(id, at_ms) {
                    state.push_undo(UndoAction::Split {
                        first_id: id,
                        start: start_ms,
                        old_end: end_ms,
                        new_id,
                    });
                    editor2.close();
                    state.refresh();
                }
            })
        };
        {
            let do_split = do_split.clone();
            entry.connect_apply(move |_| do_split());
        }
        {
            let do_split = do_split.clone();
            entry.connect_activate(move |_| do_split());
        }
        {
            let do_split = do_split.clone();
            apply.connect_clicked(move |_| do_split());
        }

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&entry);

        let editor_toolbar = adw::ToolbarView::new();
        editor_toolbar.add_top_bar(&header);
        editor_toolbar.set_content(Some(&content));
        editor.set_content(Some(&editor_toolbar));
        editor.present();
    }

    /// Manual time correction of one interval: two entries (start, end)
    /// in the local wall clock; the date of the current start is kept,
    /// only the time-of-day is edited. Invalid input marks the entries.
    fn open_edit_times_dialog(self: &Rc<Self>, id: i64) {
        let Some((start_ms, end_ms)) = self.times.borrow().get(&id).copied() else {
            return;
        };
        let editor = adw::Window::builder()
            .title(t("viewer-edit-times-title"))
            .modal(true)
            .transient_for(&self.window)
            .default_width(380)
            .default_height(200)
            .build();

        let start_entry = adw::EntryRow::builder()
            .title(t("viewer-edit-start"))
            .text(fmt_clock(start_ms))
            .show_apply_button(true)
            .build();
        let end_entry = adw::EntryRow::builder()
            .title(t("viewer-edit-end"))
            .text(fmt_clock(end_ms))
            .show_apply_button(true)
            .build();

        let apply = gtk::Button::builder().label(t("viewer-apply")).build();
        let header = gtk::HeaderBar::new();
        header.set_title_widget(Some(&gtk::Label::new(Some(&t("viewer-edit-times-title")))));
        header.pack_start(&apply);

        let do_apply: std::rc::Rc<dyn Fn()> = {
            let state = self.clone();
            let start_entry = start_entry.clone();
            let end_entry = end_entry.clone();
            let editor2 = editor.clone();
            std::rc::Rc::new(move || {
                let parse =
                    |text: &str, entry: &adw::EntryRow| -> Option<chrono::NaiveTime> {
                        entry.remove_css_class("error");
                        for format in ["%H:%M:%S", "%H:%M"] {
                            if let Ok(t) = chrono::NaiveTime::parse_from_str(text.trim(), format)
                            {
                                return Some(t);
                            }
                        }
                        entry.add_css_class("error");
                        None
                    };
                let (Some(start), Some(end)) = (
                    parse(start_entry.text().as_str(), &start_entry),
                    parse(end_entry.text().as_str(), &end_entry),
                ) else {
                    return;
                };
                // Keep the current start day; move only the time of day.
                let day = local_date(start_ms);
                let new_start = local_day_ms(day, start);
                let new_end = local_day_ms(day, end);
                if new_end <= new_start {
                    end_entry.add_css_class("error");
                    return;
                }
                if db::set_interval_times(id, new_start, new_end).is_ok() {
                    state.push_undo(UndoAction::EditTimes {
                        id,
                        start: start_ms,
                        end: end_ms,
                    });
                    editor2.close();
                    state.mutate_finished();
                }
            })
        };
        {
            let handler = do_apply.clone();
            start_entry.connect_apply(move |_| handler());
            let handler = do_apply.clone();
            let entry = start_entry.clone();
            entry.connect_activate(move |_| handler());
        }
        {
            let handler = do_apply.clone();
            end_entry.connect_apply(move |_| handler());
            let handler = do_apply.clone();
            let entry = end_entry.clone();
            entry.connect_activate(move |_| handler());
        }
        apply.connect_clicked(move |_| do_apply());

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&start_entry);
        content.append(&end_entry);

        let editor_toolbar = adw::ToolbarView::new();
        editor_toolbar.add_top_bar(&header);
        editor_toolbar.set_content(Some(&content));
        editor.set_content(Some(&editor_toolbar));
        editor.present();
    }
}

/// One toggle chip of the tag editor: toggling only edits the pending
/// set; right-click opens the management menu (rename/delete).
fn make_tag_chip(
    name: &str,
    set: &std::rc::Rc<RefCell<std::collections::BTreeSet<String>>>,
    flow: &gtk::FlowBox,
    state: &Rc<ViewState>,
) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::builder()
        .label(name)
        .active(set.borrow().contains(name))
        .build();
    {
        let set = set.clone();
        let name = name.to_string();
        button.connect_toggled(move |btn| {
            if btn.is_active() {
                set.borrow_mut().insert(name.clone());
            } else {
                set.borrow_mut().remove(&name);
            }
        });
    }
    let menu = gtk::GestureClick::new();
    menu.set_button(gdk::BUTTON_SECONDARY);
    {
        let set = set.clone();
        let flow = flow.clone();
        let state = state.clone();
        let chip_weak = button.downgrade();
        let name = name.to_string();
        menu.connect_pressed(move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let Some(chip) = chip_weak.upgrade() else { return };
            open_tag_chip_menu(&chip, &name, &set, &flow, &state);
        });
    }
    button.add_controller(menu);
    button
}

/// Right-click menu of a tag chip: rename (every link follows the tag
/// row) or delete the tag everywhere.
fn open_tag_chip_menu(
    chip: &gtk::ToggleButton,
    name: &str,
    set: &std::rc::Rc<RefCell<std::collections::BTreeSet<String>>>,
    flow: &gtk::FlowBox,
    state: &Rc<ViewState>,
) {
    let popover = gtk::Popover::new();
    let container = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .build();

    let rename = gtk::Button::builder()
        .label(t("viewer-tag-rename"))
        .css_classes(["flat"])
        .build();
    {
        let popover = popover.clone();
        let set = set.clone();
        let flow = flow.clone();
        let state = state.clone();
        let name = name.to_string();
        rename.connect_clicked(move |_| {
            popover.popdown();
            open_tag_rename_dialog(&name, &set, &flow, &state);
        });
    }
    container.append(&rename);

    let delete = gtk::Button::builder()
        .label(t("viewer-tag-delete"))
        .css_classes(["flat", "destructive-action"])
        .build();
    {
        let popover = popover.clone();
        let set = set.clone();
        let flow = flow.clone();
        let state = state.clone();
        let name = name.to_string();
        delete.connect_clicked(move |_| {
            popover.popdown();
            let dialog = adw::AlertDialog::new(
                Some(&t("viewer-tag-delete-title")),
                Some(&t_args("viewer-tag-delete-body", &[("name", &name)])),
            );
            dialog.add_response("cancel", &t("viewer-delete-cancel"));
            dialog.add_response("delete", &t("viewer-tag-delete"));
            dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let set2 = set.clone();
            let flow2 = flow.clone();
            let state2 = state.clone();
            let name2 = name.clone();
            dialog.connect_response(None, move |_, response| {
                if response != "delete" {
                    return;
                }
                if db::delete_tag(&name2).is_err() {
                    return;
                }
                set2.borrow_mut().remove(&name2);
                remove_flow_chip(&flow2, &name2);
                state2.refresh();
            });
            dialog.present(Some(&state.window));
        });
    }
    container.append(&delete);

    popover.set_child(Some(&container));
    popover.set_pointing_to(Some(&gdk::Rectangle::new(0, 0, 1, 1)));
    popover.set_parent(chip);
    {
        let popover2 = popover.clone();
        popover.connect_closed(move |_| {
            popover2.unparent();
        });
    }
    popover.popup();
}

/// Rename dialog for one tag: a prefilled entry; Apply writes the new
/// name (links follow), updates the pending set and relabels the chips.
fn open_tag_rename_dialog(
    name: &str,
    set: &std::rc::Rc<RefCell<std::collections::BTreeSet<String>>>,
    flow: &gtk::FlowBox,
    state: &Rc<ViewState>,
) {
    let editor = adw::Window::builder()
        .title(t("viewer-tag-rename-title"))
        .modal(true)
        .transient_for(&state.window)
        .default_width(380)
        .default_height(140)
        .build();
    let entry = adw::EntryRow::builder()
        .title(t("viewer-tag-name"))
        .text(name)
        .show_apply_button(true)
        .build();

    let apply = gtk::Button::builder().label(t("viewer-apply")).build();
    let header = gtk::HeaderBar::new();
    header.set_title_widget(Some(&gtk::Label::new(Some(&t("viewer-tag-rename-title")))));
    header.pack_start(&apply);

    let do_rename: std::rc::Rc<dyn Fn()> = {
        let editor = editor.clone();
        let entry = entry.clone();
        let set = set.clone();
        let flow = flow.clone();
        let state = state.clone();
        let name = name.to_string();
        std::rc::Rc::new(move || {
            let new = entry.text().trim().to_string();
            entry.remove_css_class("error");
            if new.is_empty() {
                entry.add_css_class("error");
                return;
            }
            if db::rename_tag(&name, &new).is_err() {
                // Empty name or the target name already exists.
                entry.add_css_class("error");
                return;
            }
            set.borrow_mut().remove(&name);
            set.borrow_mut().insert(new.clone());
            relabel_flow_chips(&flow, &name, &new);
            state.refresh();
            editor.close();
        })
    };
    {
        let do_rename = do_rename.clone();
        let entry = entry.clone();
        entry.connect_apply(move |_| do_rename());
    }
    {
        let do_rename = do_rename.clone();
        let entry = entry.clone();
        entry.connect_activate(move |_| do_rename());
    }
    {
        let do_rename = do_rename.clone();
        apply.connect_clicked(move |_| do_rename());
    }

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&entry);
    let editor_toolbar = adw::ToolbarView::new();
    editor_toolbar.add_top_bar(&header);
    editor_toolbar.set_content(Some(&content));
    editor.set_content(Some(&editor_toolbar));
    editor.present();
}

/// Relabel every chip of the editor flow carrying `old` (after a
/// successful rename).
fn relabel_flow_chips(flow: &gtk::FlowBox, old: &str, new: &str) {
    let mut index = 0;
    while let Some(child) = flow.child_at_index(index) {
        index += 1;
        if let Some(button) = child.child().and_then(|w| w.downcast::<gtk::ToggleButton>().ok())
            && button.label().as_deref() == Some(old)
        {
            button.set_label(new);
        }
    }
}

/// Remove the chip carrying `name` from the editor flow (after a
/// successful delete).
fn remove_flow_chip(flow: &gtk::FlowBox, name: &str) {
    let mut index = 0;
    while let Some(child) = flow.child_at_index(index) {
        index += 1;
        if let Some(button) = child.child().and_then(|w| w.downcast::<gtk::ToggleButton>().ok())
            && button.label().as_deref() == Some(name)
        {
            flow.remove(&child);
            return;
        }
    }
}

/// Save the shown rows through the GTK4 file dialog. `json` selects the
/// format; everything else (CSV) is the fallback.
/// Timesheet report dialog: day x project duration matrix for the shown
/// (filtered) range, with CSV export for invoicing. Pure presentation —
/// aggregation lives in `db::project_report_rows`.
fn open_report_dialog_impl(state: &Rc<ViewState>) {
    let rows = state.last_intervals.borrow().clone();
    let report = db::project_report_rows(&rows);
    if report.is_empty() {
        return;
    }

    // Column set: distinct projects (sorted) plus an unassigned column
    // when the range carries unassigned active time.
    let mut projects: Vec<String> = report
        .iter()
        .filter_map(|r| r.project.clone())
        .collect();
    projects.sort();
    projects.dedup();
    let has_unassigned = report.iter().any(|r| r.project.is_none());
    let mut days: Vec<chrono::NaiveDate> = report.iter().map(|r| r.date).collect();
    days.sort();
    days.dedup();

    let cell: std::collections::HashMap<(chrono::NaiveDate, Option<String>), i64> = report
        .iter()
        .map(|r| ((r.date, r.project.clone()), r.duration_ms))
        .collect();

    let dialog = adw::Window::builder()
        .title(t("viewer-report-title"))
        .modal(true)
        .transient_for(&state.window)
        .default_width(560)
        .default_height(420)
        .build();

    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();

    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();

    let grid = gtk::Grid::builder().column_spacing(16).row_spacing(6).build();
    let bold = ["bold"];
    // Header: corner + one column per project (+ unassigned).
    let mut col = 0i32;
    let corner = gtk::Label::new(Some(&t("viewer-report-day")));
    corner.set_halign(gtk::Align::Start);
    grid.attach(&corner, col, 0, 1, 1);
    col += 1;
    for project in &projects {
        let label = gtk::Label::new(Some(project));
        label.set_halign(gtk::Align::Start);
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        grid.attach(&label, col, 0, 1, 1);
        col += 1;
    }
    if has_unassigned {
        let label = gtk::Label::new(Some(&t("viewer-project-unassigned")));
        label.set_halign(gtk::Align::Start);
        label.set_xalign(0.0);
        grid.attach(&label, col, 0, 1, 1);
        col += 1;
    }
    let total_header = gtk::Label::new(Some(&t("viewer-report-total")));
    total_header.set_halign(gtk::Align::Start);
    grid.attach(&total_header, col, 0, 1, 1);

    // One row per day + a final totals row.
    let mut grid_row = 1i32;
    let mut totals_per_project: std::collections::HashMap<Option<String>, i64> =
        std::collections::HashMap::new();
    for day in days.iter() {
        let mut day_total = 0i64;
        let day_label = gtk::Label::new(Some(&day.format("%a %d.%m.").to_string()));
        day_label.set_halign(gtk::Align::Start);
        grid.attach(&day_label, 0, grid_row, 1, 1);
        let mut cell_col = 1i32;
        for project in &projects {
            let ms = cell
                .get(&(*day, Some(project.clone())))
                .copied()
                .unwrap_or(0);
            day_total += ms;
            *totals_per_project.entry(Some(project.clone())).or_insert(0) += ms;
            let label = gtk::Label::new(Some(&fmt_duration(ms)));
            label.set_halign(gtk::Align::Start);
            if ms == 0 {
                label.set_css_classes(&["dim-label"]);
            }
            grid.attach(&label, cell_col, grid_row, 1, 1);
            cell_col += 1;
        }
        if has_unassigned {
            let ms = cell.get(&(*day, None)).copied().unwrap_or(0);
            day_total += ms;
            *totals_per_project.entry(None).or_insert(0) += ms;
            let label = gtk::Label::new(Some(&fmt_duration(ms)));
            label.set_halign(gtk::Align::Start);
            if ms == 0 {
                label.set_css_classes(&["dim-label"]);
            }
            grid.attach(&label, cell_col, grid_row, 1, 1);
            cell_col += 1;
        }
        let total = gtk::Label::new(Some(&fmt_duration(day_total)));
        total.set_halign(gtk::Align::Start);
        total.set_css_classes(&bold);
        grid.attach(&total, cell_col, grid_row, 1, 1);
        grid_row += 1;
    }
    // Totals row.
    let total_label = gtk::Label::new(Some(&t("viewer-report-total")));
    total_label.set_halign(gtk::Align::Start);
    total_label.set_css_classes(&bold);
    grid.attach(&total_label, 0, grid_row, 1, 1);
    let mut cell_col = 1i32;
    for project in &projects {
        let ms = totals_per_project
            .get(&Some(project.clone()))
            .copied()
            .unwrap_or(0);
        let label = gtk::Label::new(Some(&fmt_duration(ms)));
        label.set_halign(gtk::Align::Start);
        label.set_css_classes(&bold);
        grid.attach(&label, cell_col, grid_row, 1, 1);
        cell_col += 1;
    }
    if has_unassigned {
        let ms = totals_per_project.get(&None).copied().unwrap_or(0);
        let label = gtk::Label::new(Some(&fmt_duration(ms)));
        label.set_halign(gtk::Align::Start);
        label.set_css_classes(&bold);
        grid.attach(&label, cell_col, grid_row, 1, 1);
        cell_col += 1;
    }
    let grand = totals_per_project.values().sum::<i64>();
    let grand_label = gtk::Label::new(Some(&fmt_duration(grand)));
    grand_label.set_halign(gtk::Align::Start);
    grand_label.set_css_classes(&bold);
    grid.attach(&grand_label, cell_col, grid_row, 1, 1);

    scrolled.set_child(Some(&grid));
    root.append(&scrolled);

    let export = gtk::Button::builder()
        .label(t("viewer-report-export"))
        .css_classes(["suggested-action"])
        .halign(gtk::Align::Start)
        .build();
    root.append(&export);

    let header = gtk::HeaderBar::new();
    header.set_title_widget(Some(&gtk::Label::new(Some(&t("viewer-report-title")))));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&root));
    dialog.set_content(Some(&toolbar));

    {
        let state = state.clone();
        let dialog2 = dialog.clone();
        export.connect_clicked(move |_| {
            let report = db::project_report_rows(&state.last_intervals.borrow());
            let dialog = gtk::FileDialog::builder()
                .title(t("viewer-report-export"))
                .initial_name("timesheet.csv")
                .build();
            dialog.save(
                Some(&state.window),
                gtk::gio::Cancellable::NONE,
                move |result| {
                    let Ok(file) = result else { return };
                    let Some(path) = file.path() else { return };
                    let content = db::export_report_csv(&report);
                    if let Err(e) = std::fs::write(&path, content) {
                        log::warn!("[activity-viewer] report export to {path:?} failed: {e}");
                    }
                },
            );
            let _ = &dialog2;
        });
    }

    dialog.present();
}

fn export_via_dialog(state: &Rc<ViewState>, json: bool) {
    let rows = state.last_intervals.borrow().clone();
    if rows.is_empty() {
        return;
    }
    let dialog = gtk::FileDialog::builder()
        .title(t("viewer-export"))
        .initial_name(if json { "activity.json" } else { "activity.csv" })
        .build();
    dialog.save(Some(&state.window), gtk::gio::Cancellable::NONE, move |result| {
        let Ok(file) = result else {
            return; // dismissed
        };
        let Some(path) = file.path() else {
            return;
        };
        let content = if json {
            db::export_json(&rows)
        } else {
            db::export_csv(&rows)
        };
        if let Err(e) = std::fs::write(&path, content) {
            log::warn!("[activity-viewer] export to {path:?} failed: {e}");
        }
    });
}

pub struct ActivityViewerWindow {
    pub window: adw::ApplicationWindow,
}

impl ActivityViewerWindow {
    pub fn new(
        app: &adw::Application,
        event_rx: flume::Receiver<ClientEvent>,
    ) -> Self {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title(t("viewer-title"))
            .default_width(560)
            .default_height(640)
            .build();

        // Double-click anywhere in this window must do nothing: GTK's
        // header bar embeds a window handle whose double-click gesture is
        // delegated to the compositor (niri maximizes the window, the
        // request carries no coordinates). Capture phase on the window —
        // an ancestor of the header bar — claims the sequence from the
        // second press on, which automatically denies the descendant
        // gesture; single presses stay unclaimed so buttons and rows work
        // as before.
        let double_click_blocker = gtk::GestureClick::new();
        double_click_blocker.set_button(gdk::BUTTON_PRIMARY);
        double_click_blocker
            .set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let gesture = double_click_blocker.clone();
            double_click_blocker.connect_pressed(move |_, n_press, _, _| {
                if n_press >= 2 {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                }
            });
        }
        window.add_controller(double_click_blocker);

        // Row hover highlight, batch count pill and the square work toggle.
        let hover_css = gtk::CssProvider::new();
        hover_css.load_from_data(
            ".row-hover { background-color: alpha(currentColor, 0.07); }\n\
             .count-pill { background: alpha(currentColor, 0.12); border-radius: 999px; padding: 2px 10px; min-width: 1.4em; }\n\
             .work-toggle { min-width: 28px; min-height: 28px; padding: 0; margin: 0 4px 0 8px; font-weight: bold; }\n\
             .day-cell { min-width: 36px; min-height: 36px; padding: 0; border-radius: 8px; }\n\
             .day-other { opacity: 0.35; }\n\
             .day-mid { background: alpha(@accent_bg_color, 0.35); border-radius: 0; }\n\
             .tag-chip { background: alpha(currentColor, 0.12); border-radius: 999px; padding: 1px 6px; font-size: 80%; }\n\
             .grouped { border-left: 3px solid alpha(currentColor, 0.45); }",
        );
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().expect("no display"),
            &hover_css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let today = Utc::now().with_timezone(&chrono::Local).date_naive();
        let (initial_from, initial_to) = Preset::Today.resolve(today);

        let date_label = gtk::Label::builder().css_classes(["heading"]).build();
        // The period button keeps the calendar icon and now carries the
        // selected range text as its label.
        let period_content = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();
        period_content.append(
            &gtk::Image::builder()
                .icon_name("x-office-calendar-symbolic")
                .build(),
        );
        period_content.append(&date_label);
        let period_button = gtk::MenuButton::builder()
            .child(&period_content)
            .tooltip_text(t("viewer-pick-period").as_str())
            .build();
        let prev_button = gtk::Button::from_icon_name("go-previous-symbolic");
        let next_button = gtk::Button::from_icon_name("go-next-symbolic");
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text(t("viewer-menu-tooltip").as_str())
            .build();
        // Records/Applications switch lives in the header as a dropdown.
        let view_button = gtk::MenuButton::builder()
            .label(t("viewer-tab-records"))
            .css_classes(["flat"])
            .build();
        // Live updates: toggles reacting to daemon notifications. The
        // icon shows what pressing does (pause while live, resume while
        // paused); the subscription itself never stops, so pausing the
        // VIEWER never pauses the daemon's recording.
        let live_button = gtk::ToggleButton::builder()
            .icon_name("media-playback-pause-symbolic")
            .active(true)
            .css_classes(["flat"])
            .sensitive(false)
            .tooltip_text(t("viewer-live-unavailable"))
            .build();
        // Undo: reverses the last destructive edit (delete/split/time
        // edit) in memory; disabled until one happened.
        let undo_button = gtk::Button::from_icon_name("edit-undo-symbolic");
        undo_button.set_tooltip_text(Some(&t("viewer-undo")));
        undo_button.set_sensitive(false);
        // Tag filter: a popover of check buttons, one per known tag;
        // checking any narrows the view to rows carrying that tag.
        let filter_button = gtk::MenuButton::builder()
            .icon_name("funnel-symbolic")
            .tooltip_text(t("viewer-filter").as_str())
            .css_classes(["flat"])
            .build();
        let filter_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(8)
            .margin_end(8)
            .build();
        let filter_popover = gtk::Popover::new();
        filter_popover.set_child(Some(&filter_box));
        filter_button.set_popover(Some(&filter_popover));

        // Timesheet report (day x project matrix): hidden until the
        // range carries project data.
        let report_button = gtk::Button::builder()
            .icon_name("view-grid-symbolic")
            .css_classes(["flat"])
            .tooltip_text(t("viewer-report"))
            .visible(false)
            .build();

        let header = gtk::HeaderBar::new();
        // View switch sits at the absolute left, menu at the absolute
        // right; the range selection group is the header's centered
        // title widget.
        header.pack_start(&view_button);
        header.pack_start(&filter_button);
        header.pack_start(&undo_button);
        header.pack_start(&live_button);
        header.pack_start(&report_button);
        header.pack_end(&menu_button);
        let period_group = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();
        period_group.append(&prev_button);
        period_group.append(&period_button);
        period_group.append(&next_button);
        header.set_title_widget(Some(&period_group));

        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();

        // Hamburger menu content: destructive maintenance actions live here.
        let export_csv_item = gtk::Button::builder()
            .label(t("viewer-export-csv"))
            .css_classes(["flat"])
            .build();
        let export_json_item = gtk::Button::builder()
            .label(t("viewer-export-json"))
            .css_classes(["flat"])
            .build();
        let menu_delete_button = gtk::Button::builder()
            .label(t("viewer-menu-delete"))
            .css_classes(["destructive-action"])
            .build();
        let menu_popover = gtk::Popover::new();
        {
            let container = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .margin_top(12)
                .margin_bottom(12)
                .margin_start(12)
                .margin_end(12)
                .build();
            container.append(&export_csv_item);
            container.append(&export_json_item);
            container.append(&menu_delete_button);
            menu_popover.set_child(Some(&container));
        }
        menu_button.set_popover(Some(&menu_popover));

        // Content: stats columns and the records/applications stack. Both
        // pages stay alive; switching never rebuilds (no flicker).
        let stats_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(24)
            .halign(gtk::Align::Center)
            .margin_top(12)
            .margin_bottom(6)
            .build();
        let records_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .build();
        let apps_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        let stack = gtk::Stack::new();
        stack.set_vhomogeneous(false);
        stack.add_titled(&records_box, Some("records"), &t("viewer-tab-records"));
        stack.add_titled(&apps_box, Some("apps"), &t("viewer-tab-apps"));

        let empty_title = gtk::Label::builder().css_classes(["heading"]).build();
        let empty_body = gtk::Label::builder()
            .css_classes(["dim-label"])
            .wrap(true)
            .justify(gtk::Justification::Center)
            .max_width_chars(40)
            .build();
        let empty_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        empty_box.append(&empty_title);
        empty_box.append(&empty_body);

        let content_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_top(6)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content_box.append(&stats_box);
        content_box.append(&stack);
        content_box.append(&empty_box);

        let clamp = adw::Clamp::builder()
            .maximum_size(700)
            .child(&content_box)
            .build();
        scrolled.set_child(Some(&clamp));

        // Selection action bar (GtkActionBar centers its content): the
        // close button ends selection, the rest operates on the picked
        // rows. Category and note actions live in the attached menu.
        let batch_count_label = gtk::Label::builder()
            .label("0")
            .css_classes(["caption", "bold", "count-pill"])
            .build();
        let batch_work_item = gtk::Button::builder()
            .label(t("viewer-batch-work"))
            .build();
        let batch_other_item = gtk::Button::builder()
            .label(t("viewer-batch-other"))
            .build();
        let batch_project_item = gtk::Button::builder()
            .label(t("viewer-batch-project"))
            .build();
        let batch_note_item = gtk::Button::builder()
            .label(t("viewer-note-title"))
            .build();
        let batch_tag_item = gtk::Button::builder()
            .label(t("viewer-tags-edit"))
            .build();
        let batch_group_item = gtk::Button::builder()
            .label(t("viewer-group"))
            .build();
        let batch_ungroup_item = gtk::Button::builder()
            .label(t("viewer-ungroup"))
            .build();
        let batch_split_item = gtk::Button::builder()
            .label(t("viewer-split"))
            .build();
        let batch_menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .build();
        batch_menu_button.set_sensitive(false);
        // The bar sits at the window bottom edge: open the menu upward.
        batch_menu_button.set_direction(gtk::ArrowType::Up);
        let batch_menu_popover = gtk::Popover::new();
        {
            let container = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .margin_top(12)
                .margin_bottom(12)
                .margin_start(12)
                .margin_end(12)
                .build();
            container.append(&batch_work_item);
            container.append(&batch_other_item);
            container.append(&batch_project_item);
            container.append(&batch_note_item);
            container.append(&batch_tag_item);
            container.append(&batch_group_item);
            container.append(&batch_ungroup_item);
            container.append(&batch_split_item);
            batch_menu_popover.set_child(Some(&container));
        }
        batch_menu_button.set_popover(Some(&batch_menu_popover));
        let batch_delete_button = gtk::Button::from_icon_name("user-trash-symbolic");
        batch_delete_button.set_tooltip_text(Some(&t("viewer-batch-delete")));
        batch_delete_button.set_sensitive(false);
        // `close-symbolic` does not exist in Adwaita; the window-close
        // glyph (from the `ui` context) is the standard exit mark.
        let batch_close_button = gtk::Button::from_icon_name("window-close-symbolic");
        batch_close_button.set_tooltip_text(Some(&t("viewer-batch-close")));
        let batch_center = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .halign(gtk::Align::Center)
            .css_classes(["toolbar", "osd"])
            .build();
        batch_center.append(&batch_close_button);
        batch_center.append(&batch_count_label);
        batch_center.append(&batch_delete_button);
        batch_center.append(&batch_menu_button);
        // No ActionBar here: it would paint a full-width background
        // strip. The toolbar/osd pill floats on its own.
        batch_center.set_margin_bottom(8);

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        // The batch bar FLOATS over the bottom edge of the content: it
        // must never limit the content height (no reserved strip).
        let content_overlay = gtk::Overlay::new();
        content_overlay.set_child(Some(&scrolled));
        let batch_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .transition_duration(250)
            .valign(gtk::Align::End)
            .halign(gtk::Align::Center)
            .child(&batch_center)
            .reveal_child(false)
            .build();
        content_overlay.add_overlay(&batch_revealer);
        toolbar.set_content(Some(&content_overlay));
        window.set_content(Some(&toolbar));

        let state = Rc::new(ViewState {
            window: window.clone(),
            batch_revealer: batch_revealer.clone(),
            date_label,
            view_button: view_button.clone(),
            prev_button,
            next_button,
            menu_delete_button,
            stats_box,
            stack: stack.clone(),
            records_box,
            apps_box,
            empty_box,
            empty_title,
            empty_body,
            batch_count_label,
            batch_close_button,
            batch_menu_button,
            batch_work_item,
            batch_other_item,
            batch_project_item,
            batch_note_item,
            batch_tag_item: batch_tag_item.clone(),
            batch_group_item: batch_group_item.clone(),
            batch_ungroup_item: batch_ungroup_item.clone(),
            batch_split_item: batch_split_item.clone(),
            batch_delete_button,
            scrolled,
            today,
            from: Cell::new(initial_from),
            to: Cell::new(initial_to),
            selecting: Cell::new(false),
            selected: RefCell::new(HashSet::new()),
            checks: RefCell::new(std::collections::HashMap::new()),
            slots: RefCell::new(std::collections::HashMap::new()),
            notes: RefCell::new(std::collections::HashMap::new()),
            categories: RefCell::new(std::collections::HashMap::new()),
            kinds: RefCell::new(std::collections::HashMap::new()),
            groups: RefCell::new(std::collections::HashMap::new()),
            times: RefCell::new(std::collections::HashMap::new()),
            tag_filter: RefCell::new(Vec::new()),
            project_filter: RefCell::new(db::ProjectFilter::Any),
            last_intervals: RefCell::new(Vec::new()),
            export_csv_item: export_csv_item.clone(),
            report_button: report_button.clone(),
            export_json_item: export_json_item.clone(),
            undo_stack: RefCell::new(Vec::new()),
            undo_button: undo_button.clone(),
            render_limit: Cell::new(TIMELINE_CAP),
            last_range: Cell::new((None, None)),
            live_paused: Cell::new(false),
            daemon_up: Cell::new(false),
            live_scheduled: Cell::new(false),
            live_dirty: Cell::new(false),
            live_button: live_button.clone(),
        });

        // Filter popover: rebuilt on every open so newly created tags
        // appear without a restart. Toggling applies immediately.
        {
            let state = state.clone();
            let filter_box = filter_box.clone();
            let filter_button2 = filter_button.clone();
            // Button highlight reflects both axes (tags + project).
            let update_filter_button = |state: &Rc<ViewState>, filter_button: &gtk::MenuButton| {
                let active =
                    !state.tag_filter.borrow().is_empty()
                        || *state.project_filter.borrow() != db::ProjectFilter::Any;
                filter_button.set_css_classes(if active {
                    &["flat", "suggested-action"]
                } else {
                    &["flat"]
                });
            };
            let rebuild = move |filter_box: &gtk::Box, state: &Rc<ViewState>| {
                while let Some(child) = filter_box.first_child() {
                    filter_box.remove(&child);
                }
                let names = db::list_tags();
                if names.is_empty() {
                    filter_box.append(
                        &gtk::Label::builder()
                            .label(t("viewer-filter-empty"))
                            .css_classes(["dim-label"])
                            .build(),
                    );
                }
                for name in names {
                    let check = gtk::CheckButton::builder()
                        .label(&name)
                        .active(state.tag_filter.borrow().contains(&name))
                        .build();
                    {
                        let state = state.clone();
                        let name = name.clone();
                        let filter_button = filter_button2.clone();
                        check.connect_toggled(move |btn| {
                            let mut filter = state.tag_filter.borrow_mut();
                            if btn.is_active() {
                                if !filter.contains(&name) {
                                    filter.push(name.clone());
                                }
                            } else {
                                filter.retain(|tag| tag != &name);
                            }
                            drop(filter);
                            update_filter_button(&state, &filter_button);
                            state.refresh();
                        });
                    }
                    filter_box.append(&check);
                }
                // Reset item at the end: clears the filter in one click.
                let all = gtk::Button::builder()
                    .label(t("viewer-filter-all"))
                    .css_classes(["flat"])
                    .build();
                {
                    let state = state.clone();
                    let filter_button = filter_button2.clone();
                    all.connect_clicked(move |_| {
                        state.tag_filter.borrow_mut().clear();
                        update_filter_button(&state, &filter_button);
                        state.refresh();
                    });
                }
                filter_box.append(&all);

                // Project section: only when project data exists (the
                // whole project agenda is opt-in via containers).
                let projects = db::distinct_projects();
                if !projects.is_empty() {
                    filter_box.append(
                        &gtk::Separator::builder()
                            .orientation(gtk::Orientation::Horizontal)
                            .margin_top(6)
                            .margin_bottom(2)
                            .build(),
                    );
                    filter_box.append(
                        &gtk::Label::builder()
                            .label(t("viewer-project-filter"))
                            .halign(gtk::Align::Start)
                            .css_classes(["bold"])
                            .build(),
                    );
                    // Radio group: exactly one of (any | unassigned | name).
                    let current = state.project_filter.borrow().clone();
                    let group = gtk::CheckButton::with_label(&t("viewer-filter-all"));
                    group.set_active(current == db::ProjectFilter::Any);
                    let first = Some(group.clone());
                    filter_box.append(&group);
                    {
                        let state = state.clone();
                        let filter_button = filter_button2.clone();
                        group.connect_toggled(move |btn| {
                            if btn.is_active() {
                                *state.project_filter.borrow_mut() =
                                    db::ProjectFilter::Any;
                                update_filter_button(&state, &filter_button);
                                state.refresh();
                            }
                        });
                    }
                    let unassigned =
                        gtk::CheckButton::with_label(&t("viewer-project-unassigned"));
                    let anchor = first.clone().expect("radio group anchor");
                    unassigned.set_group(Some(&anchor));
                    unassigned.set_active(current == db::ProjectFilter::Unassigned);
                    filter_box.append(&unassigned);
                    {
                        let state = state.clone();
                        let filter_button = filter_button2.clone();
                        unassigned.connect_toggled(move |btn| {
                            if btn.is_active() {
                                *state.project_filter.borrow_mut() =
                                    db::ProjectFilter::Unassigned;
                                update_filter_button(&state, &filter_button);
                                state.refresh();
                            }
                        });
                    }
                    for name in &projects {
                        let check =
                            gtk::CheckButton::with_label(name);
                        let anchor = first.clone().expect("radio group anchor");
                        check.set_group(Some(&anchor));
                        check.set_active(
                            current == db::ProjectFilter::Named(name.clone()),
                        );
                        filter_box.append(&check);
                        {
                            let state = state.clone();
                            let name = name.clone();
                            let filter_button = filter_button2.clone();
                            check.connect_toggled(move |btn| {
                                if btn.is_active() {
                                    *state.project_filter.borrow_mut() =
                                        db::ProjectFilter::Named(name.clone());
                                    update_filter_button(&state, &filter_button);
                                    state.refresh();
                                }
                            });
                        }
                    }
                }
            };
            rebuild(&filter_box, &state);
            {
                // Rebuild on every OPEN: the popover maps each time it
                // pops up, so renames and new tags appear without a
                // restart. (The button itself stays mapped the whole
                // window lifetime - its map signal fires only once.)
                let filter_box = filter_box.clone();
                let state = state.clone();
                filter_popover.connect_map(move |_| rebuild(&filter_box, &state));
            }
        }

        // View dropdown: records or applications; both pages stay alive.
        {
            let popover = gtk::Popover::new();
            let container = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(4)
                .margin_top(8)
                .margin_bottom(8)
                .margin_start(8)
                .margin_end(8)
                .build();
            for (name, key) in [("records", "viewer-tab-records"), ("apps", "viewer-tab-apps")] {
                let item = gtk::Button::builder()
                    .label(t(key))
                    .css_classes(["flat"])
                    .build();
                let state = state.clone();
                let popover = popover.clone();
                let view_button = view_button.clone();
                item.connect_clicked(move |_| {
                    state.stack.set_visible_child_name(name);
                    view_button.set_label(t(key).as_str());
                    popover.popdown();
                });
                container.append(&item);
            }
            popover.set_child(Some(&container));
            view_button.set_popover(Some(&popover));
        }

        // Period picker popover: a single-column preset list; "Jiný
        // rozsah" reveals a second column with the explicit two-calendar
        // range editor.
        {
            let popover = gtk::Popover::new();
            let picker = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(12)
                .margin_top(12)
                .margin_bottom(12)
                .margin_start(12)
                .margin_end(12)
                .build();

            let preset_list = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(4)
                .valign(gtk::Align::Center)
                .build();

            // The explicit range editor: hidden until "Jiný rozsah".
            let custom_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(10)
                .visible(false)
                .valign(gtk::Align::Center)
                .build();

            let from_row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(8)
                .halign(gtk::Align::Center)
                .build();
            from_row.append(&gtk::Label::new(Some(&t("viewer-from"))));
            let from_entry = gtk::Entry::builder()
                .width_chars(10)
                .build();
            from_row.append(&from_entry);
            let to_row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(8)
                .halign(gtk::Align::Center)
                .build();
            to_row.append(&gtk::Label::new(Some(&t("viewer-to"))));
            let to_entry = gtk::Entry::builder()
                .width_chars(10)
                .build();
            to_row.append(&to_entry);

            // Custom range calendar: GTK has no stock range calendar
            // (GtkCalendar picks a single date), so the month grid is
            // built here: first click sets Od, second sets Do, the
            // picked range is highlighted in place.
            let cal = std::rc::Rc::new(std::cell::RefCell::new(MonthCal {
                view: state
                    .from
                    .get()
                    .map(|d| (d.year(), d.month()))
                    .unwrap_or_else(|| (state.today.year(), state.today.month())),
                from: None,
                to: None,
            }));
            let day_grid = gtk::Grid::builder()
                .row_spacing(2)
                .column_spacing(2)
                .halign(gtk::Align::Center)
                .build();
            let month_label = gtk::Label::builder()
                .css_classes(["heading"])
                .width_chars(14)
                .halign(gtk::Align::Center)
                .build();
            let month_prev = gtk::Button::from_icon_name("go-previous-symbolic");
            let month_next = gtk::Button::from_icon_name("go-next-symbolic");
            let nav = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(6)
                .halign(gtk::Align::Center)
                .build();
            nav.append(&month_prev);
            nav.append(&month_label);
            nav.append(&month_next);

            let redraw: RedrawHandle = std::rc::Rc::new(std::cell::RefCell::new(None));
            for (button, delta) in [(&month_prev, -1), (&month_next, 1)] {
                let cal = cal.clone();
                let redraw = redraw.clone();
                button.connect_clicked(move |_| {
                    {
                        let mut c = cal.borrow_mut();
                        c.view = month_view_shift(c.view, delta);
                    }
                    if let Some(fill) = redraw.borrow().as_ref() {
                        fill();
                    }
                });
            }

            // The preset item matching the CURRENT range is highlighted;
            // recomputed every time the popover opens (prev/next change
            // the range between opens).
            let preset_buttons: Vec<(Preset, gtk::Button)> = Preset::ALL
                .iter()
                .map(|preset| {
                    let button = gtk::Button::builder()
                        .label(t(preset.label_key()))
                        .css_classes(["flat"])
                        .halign(gtk::Align::Fill)
                        .build();
                    (preset.to_owned(), button)
                })
                .collect();
            for (preset, button) in &preset_buttons {
                let preset = *preset;
                let state = state.clone();
                let popover = popover.clone();
                let custom_box = custom_box.clone();
                button.connect_clicked(move |_| {
                    let (from, to) = preset.resolve(state.today);
                    state.from.set(from);
                    state.to.set(to);
                    custom_box.set_visible(false);
                    popover.popdown();
                    state.refresh();
                });
                preset_list.append(button);
            }

            let custom = gtk::Button::builder()
                .label(t("viewer-preset-custom"))
                .css_classes(["flat"])
                .halign(gtk::Align::Fill)
                .build();
            {
                let state = state.clone();
                let custom_box = custom_box.clone();
                let from_entry = from_entry.clone();
                let to_entry = to_entry.clone();
                let cal = cal.clone();
                let redraw = redraw.clone();
                custom.connect_clicked(move |_| {
                    // Prefill with the current range and show it on the
                    // calendar.
                    if let Some(from) = state.from.get() {
                        from_entry.set_text(&from.format("%d.%m.%Y").to_string());
                    }
                    if let Some(to) = state.to.get() {
                        to_entry.set_text(&to.format("%d.%m.%Y").to_string());
                    }
                    {
                        let mut c = cal.borrow_mut();
                        c.from = state.from.get();
                        c.to = state.to.get();
                        c.view = state
                            .from
                            .get()
                            .map(|d| (d.year(), d.month()))
                            .unwrap_or_else(|| (state.today.year(), state.today.month()));
                    }
                    if let Some(fill) = redraw.borrow().as_ref() {
                        fill();
                    }
                    custom_box.set_visible(true);
                });
            }
            preset_list.append(&custom);

            picker.append(&preset_list);

            let apply = gtk::Button::builder().label(t("viewer-apply")).build();
            let apply_state = state.clone();
            let popover2 = popover.clone();
            let apply_cal = cal.clone();
            let apply_redraw = redraw.clone();
            let apply_from_entry = from_entry.clone();
            let apply_to_entry = to_entry.clone();
            apply.connect_clicked(move |_| {
                let parse = |text: &str, entry: &gtk::Entry| -> Option<NaiveDate> {
                    entry.remove_css_class("error");
                    for format in ["%d.%m.%Y", "%Y-%m-%d"] {
                        if let Ok(date) = NaiveDate::parse_from_str(text.trim(), format) {
                            return Some(date);
                        }
                    }
                    entry.add_css_class("error");
                    None
                };
                let (Some(from), Some(to)) = (
                    parse(apply_from_entry.text().as_str(), &apply_from_entry),
                    parse(apply_to_entry.text().as_str(), &apply_to_entry),
                ) else {
                    return;
                };
                apply_state.from.set(Some(from));
                apply_state.to.set(Some(to));
                {
                    let mut c = apply_cal.borrow_mut();
                    c.from = Some(from);
                    c.to = Some(to);
                    c.view = (from.year(), from.month());
                }
                if let Some(fill) = apply_redraw.borrow().as_ref() {
                    fill();
                }
                popover2.popdown();
                apply_state.refresh();
            });

            // The custom column layout: calendar first, Od/Do beneath,
            // apply last.
            custom_box.append(&nav);
            custom_box.append(&day_grid);
            custom_box.append(&from_row);
            custom_box.append(&to_row);
            custom_box.append(&apply);

            month_grid_fill(
                &day_grid,
                &month_label,
                &cal,
                &redraw,
                &from_entry,
                &to_entry,
            );
            *redraw.borrow_mut() = Some(Box::new({
                let cal = cal.clone();
                let redraw = redraw.clone();
                let day_grid = day_grid.clone();
                let month_label = month_label.clone();
                let from_entry = from_entry.clone();
                let to_entry = to_entry.clone();
                move || {
                    month_grid_fill(
                        &day_grid,
                        &month_label,
                        &cal,
                        &redraw,
                        &from_entry,
                        &to_entry,
                    );
                }
            }));

            picker.append(&custom_box);

            // Highlight the preset matching the current range.
            {
                let state = state.clone();
                popover.connect_map(move |_| {
                    let from = state.from.get();
                    let to = state.to.get();
                    for (preset, button) in &preset_buttons {
                        let (pf, pt) = preset.resolve(state.today);
                        // The active preset reads as a suggested action;
                        // every other item stays flat.
                        button.set_css_classes(if pf == from && pt == to {
                            &["flat", "suggested-action"]
                        } else {
                            &["flat"]
                        });
                    }
                });
            }

            popover.set_child(Some(&picker));
            period_button.set_popover(Some(&popover));
        }

        {
            let s = state.clone();
            let prev = s.prev_button.clone();
            prev.connect_clicked(move |_| {
                let span = step_days(s.from.get(), s.to.get());
                let (from, to) = shift_range(s.from.get(), s.to.get(), -span);
                s.from.set(from);
                s.to.set(to);
                s.refresh();
            });
            let s = state.clone();
            let next = s.next_button.clone();
            next.connect_clicked(move |_| {
                let span = step_days(s.from.get(), s.to.get());
                let (from, to) = shift_range(s.from.get(), s.to.get(), span);
                s.from.set(from);
                s.to.set(to);
                s.refresh();
            });
        }

        {
            // Purge the shown period after a destructive confirmation.
            let s = state.clone();
            let menu_delete = s.menu_delete_button.clone();
            menu_delete.connect_clicked(move |_| {
                let count = db::load_range(s.from.get(), s.to.get()).interval_count();
                // Snapshot before the dialog: every row of the range is
                // restorable through undo afterwards.
                let snapshot = std::rc::Rc::new(std::cell::RefCell::new(Some({
                    let ids: Vec<i64> = db::load_range(s.from.get(), s.to.get())
                        .intervals
                        .iter()
                        .map(|row| row.id)
                        .collect();
                    db::fetch_full(&ids)
                })));
                let dialog = adw::AlertDialog::new(
                    Some(&t("viewer-delete-heading")),
                    Some(&t_args("viewer-delete-body", &[("count", &count.to_string())])),
                );
                dialog.add_response("cancel", &t("viewer-delete-cancel"));
                dialog.add_response("delete", &t("viewer-delete-confirm"));
                dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");
                let s2 = s.clone();
                let snapshot = snapshot.clone();
                let window2 = s.window.clone();
                dialog.connect_response(None, move |_, response| {
                    if response == "delete"
                        && db::delete_range(s2.from.get(), s2.to.get()).is_ok()
                    {
                        if let Some(rows) = snapshot.borrow_mut().take() {
                            s2.push_undo(UndoAction::Delete(rows));
                        }
                        s2.mutate_finished();
                    }
                });
                dialog.present(Some(&window2));
            });
        }

        {
            let s = state.clone();
            let button = s.undo_button.clone();
            button.connect_clicked(move |_| {
                s.undo_last();
            });
        }

        {
            let s = state.clone();
            let button = s.report_button.clone();
            button.connect_clicked(move |_| {
                open_report_dialog_impl(&s);
            });
        }

        // Export: native save dialog, current range rows (tag filter
        // respected), overwrite on accept.
        {
            let s = state.clone();
            let json = false;
            let item = s.export_csv_item.clone();
            item.connect_clicked(move |_| export_via_dialog(&s, json));
        }
        {
            let s = state.clone();
            let json = true;
            let item = s.export_json_item.clone();
            item.connect_clicked(move |_| export_via_dialog(&s, json));
        }

        {
            let s = state.clone();
            let close = s.batch_close_button.clone();
            close.connect_clicked(move |_| {
                s.exit_selection();
            });
            let s = state.clone();
            let delete = s.batch_delete_button.clone();
            delete.connect_clicked(move |_| {
                let ids = s.selected_ids();
                if ids.is_empty() {
                    return;
                }
                let snapshot = db::fetch_full(&ids);
                if db::delete_many(&ids).is_ok() {
                    s.push_undo(UndoAction::Delete(snapshot));
                    s.mutate_finished();
                }
            });
            let s = state.clone();
            let work = s.batch_work_item.clone();
            work.connect_clicked(move |_| {
                let ids = s.selected_ids();
                if ids.is_empty() {
                    return;
                }
                if db::set_category_many(&ids, "work").is_ok() {
                    s.mutate_finished();
                }
            });
            let s = state.clone();
            let other = s.batch_other_item.clone();
            other.connect_clicked(move |_| {
                let ids = s.selected_ids();
                if ids.is_empty() {
                    return;
                }
                if db::set_category_many(&ids, "other").is_ok() {
                    s.mutate_finished();
                }
            });
            let s = state.clone();
            let project = s.batch_project_item.clone();
            project.connect_clicked(move |_| {
                let ids = s.selected_ids();
                if ids.is_empty() {
                    return;
                }
                s.open_project_editor(ids);
            });
            let s = state.clone();
            let note = s.batch_note_item.clone();
            note.connect_clicked(move |_| {
                let ids = s.selected_ids();
                if ids.is_empty() {
                    return;
                }
                s.open_note_editor(ids);
            });
            let s = state.clone();
            let tag = s.batch_tag_item.clone();
            tag.connect_clicked(move |_| {
                let ids = s.selected_ids();
                if ids.is_empty() {
                    return;
                }
                s.open_tag_editor(ids);
            });
            let s = state.clone();
            let group = s.batch_group_item.clone();
            group.connect_clicked(move |_| {
                let ids = s.selected_ids();
                if ids.len() < 2 {
                    return;
                }
                if db::group_intervals(&ids).is_ok() {
                    s.mutate_finished();
                }
            });
            let s = state.clone();
            let ungroup = s.batch_ungroup_item.clone();
            ungroup.connect_clicked(move |_| {
                let ids = s.selected_ids();
                if ids.is_empty() {
                    return;
                }
                if db::ungroup_intervals(&ids).is_ok() {
                    s.mutate_finished();
                }
            });
            let s = state.clone();
            let split = s.batch_split_item.clone();
            split.connect_clicked(move |_| {
                let ids = s.selected_ids();
                if ids.len() != 1 {
                    return;
                }
                s.open_split_dialog(ids[0]);
            });
        }

        // Pause/resume the live updates (subscription keeps running).
        {
            let s = state.clone();
            state.live_button.connect_toggled({
                let button = state.live_button.clone();
                move |_| {
                    s.live_paused.set(!button.is_active());
                    s.update_live_button();
                    if !s.live_paused.get() && s.live_dirty.replace(false) {
                        // Catch up immediately with whatever happened
                        // while paused; the throttle resumes from here.
                        log::debug!("[activity-viewer] live refresh (unpause catch-up)");
                        s.refresh();
                    }
                }
            });
        }

        // Daemon notifications -> debounced reload (read path: tokio task
        // -> flume -> glib future; flume is executor-agnostic).
        {
            let s = state.clone();
            glib::spawn_future_local(async move {
                while let Ok(event) = event_rx.recv_async().await {
                    s.on_daemon_event(event);
                }
                log::warn!("[activity-viewer] daemon event loop exited");
            });
        }

        state.refresh();
        Self { window }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_range_gate() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 14).expect("valid date");
        // Unbounded sides always include today.
        assert!(range_includes_today(None, None, today));
        assert!(range_includes_today(None, Some(today), today));
        assert!(range_includes_today(Some(today), None, today));
        // A range covering today, including single-day and touching edges.
        assert!(range_includes_today(Some(today), Some(today), today));
        assert!(range_includes_today(
            Some(NaiveDate::from_ymd_opt(2026, 12, 13).expect("valid date")),
            Some(NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date")),
            today
        ));
        // Historical or future-only ranges never refresh live.
        assert!(!range_includes_today(
            Some(NaiveDate::from_ymd_opt(2026, 12, 1).expect("valid date")),
            Some(NaiveDate::from_ymd_opt(2026, 12, 13).expect("valid date")),
            today
        ));
        assert!(!range_includes_today(
            Some(NaiveDate::from_ymd_opt(2026, 12, 15).expect("valid date")),
            Some(NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date")),
            today
        ));
    }

    #[test]
    fn live_relevance_matches_activity_entities() {
        let status = Urn::parse("activity/activity-status/main").expect("urn");
        assert!(live_relevant(
            Some(&ACTIVITY_STATUS_ENTITY_TYPE.to_string()),
            &status
        ));
        assert!(live_relevant(None, &status), "urn prefix alone suffices");
        assert!(
            live_relevant(Some(&"battery".to_string()), &status),
            "the plugin prefix of the urn decides (same plugin only sends activity entities)"
        );
        // Either signal alone marks the tick relevant (the daemon sends
        // both consistently; OR only admits harmless extra refreshes).
        let clock = Urn::parse("clock/clock/main").expect("urn");
        assert!(live_relevant(
            Some(&ACTIVITY_STATUS_ENTITY_TYPE.to_string()),
            &clock
        ));
        let battery = Urn::parse("power/battery/BAT0").expect("urn");
        assert!(!live_relevant(
            Some(&"battery".to_string()),
            &battery
        ), "foreign plugin entities never tick");
    }
}
