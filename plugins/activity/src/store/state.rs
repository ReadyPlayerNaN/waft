//! Activity session state machine.
//!
//! Pure logic over wall-clock timestamps: consumes monitoring events and
//! produces closed interval records. The state lives in memory; the
//! in-progress interval is mirrored to SQLite periodically (see `persist`)
//! so a crash loses at most the flush window.

/// Interval kinds recorded in the log.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IntervalKind {
    /// A focused-window session.
    Active,
    /// No input for the configured threshold.
    Idle,
    /// The logind session is locked.
    Locked,
}

impl IntervalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            IntervalKind::Active => "active",
            IntervalKind::Idle => "idle",
            IntervalKind::Locked => "locked",
        }
    }
}

/// One recorded interval.
#[derive(Debug, Clone, PartialEq)]
pub struct Interval {
    pub kind: IntervalKind,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub window_id: Option<String>,
    pub workspace_id: Option<u64>,
    /// Project container attribution (from the window's cgroup); `None`
    /// for non-project windows and for idle/locked segments.
    pub project: Option<String>,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// A focused window as last known.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRef {
    pub id: String,
    pub app_id: String,
    pub title: String,
    pub workspace_id: Option<u64>,
    /// Project container the window's process runs in (from its cgroup).
    pub project: Option<String>,
}

/// The in-progress interval, if any.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Phase {
    Active(ActiveSession),
    Idle,
    Locked,
    /// Tracking on, but nothing is being recorded (e.g. no focused window).
    #[default]
    None,
}

/// An active (focused-window) session in progress.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveSession {
    pub app_id: String,
    pub title: String,
    pub window_id: Option<String>,
    pub workspace_id: Option<u64>,
    pub project: Option<String>,
    pub start_ms: i64,
}

/// Monitoring events, compositor and logind alike.
#[derive(Debug, Clone)]
pub enum Event {
    /// The focused window changed (or a window opened and gained focus).
    FocusChanged { window: WindowRef },
    /// The focused window's title changed.
    TitleChanged { window_id: String, title: String },
    /// The focused window closed.
    FocusClosed,
    /// No input for the idle threshold.
    Idled,
    /// Input resumed.
    Resumed,
    /// The session was locked.
    Locked,
    /// The session was unlocked.
    Unlocked,
    /// System is going down (suspend).
    Sleep,
    /// System woke up.
    Wake,
}

/// The tracking state.
/// Focus switches younger than this do not close the running segment;
/// they are absorbed by the next event (see the FocusChanged guard).
pub const FOCUS_FLICKER_MS: i64 = 1000;

#[derive(Debug, Clone)]
pub struct State {
    pub enabled: bool,
    /// app_ids whose active intervals count as work (mirrors config).
    pub work_apps: Vec<String>,
    pub log_titles: bool,
    pub idle_threshold_s: u64,
    pub retention_days: u64,
    pub phase: Phase,
    /// Last known focused window (kept across idle / lock for resume).
    pub last_focus: Option<WindowRef>,
}

impl State {
    pub fn new(enabled: bool, log_titles: bool, idle_threshold_s: u64, retention_days: u64) -> Self {
        Self {
            enabled,
            log_titles,
            idle_threshold_s,
            retention_days,
            work_apps: Vec::new(),
            phase: Phase::None,
            last_focus: None,
        }
    }
}

/// Apply an event at `now_ms`, returning any interval that got closed.
///
/// Disabled tracking consumes everything and records nothing.
pub fn apply(state: &mut State, event: Event, now_ms: i64) -> Option<Interval> {
    if !state.enabled {
        return None;
    }

    match event {
        Event::FocusChanged { window } => {
            state.last_focus = Some(window.clone());
            match &state.phase {
                Phase::Locked => None, // focus events while locked are noise
                Phase::Active(active) if active.window_id.as_deref() == Some(window.id.as_str())
                    && active.title == window.title =>
                {
                    None // same window, same title
                }
                // Focus flicker guard: a switch away from a segment younger
                // than the threshold is absorbed instead of closing it -
                // the NEXT event closes the segment (now covering the
                // flicker window). Focus fights between windows (several
                // switches per second) then yield one segment instead of
                // n sub-second rows. Misattribution is bounded by the
                // threshold.
                Phase::Active(active) if now_ms - active.start_ms < FOCUS_FLICKER_MS => {
                    None
                }
                Phase::Active(_) | Phase::Idle | Phase::None => {
                    let closed = match std::mem::replace(&mut state.phase, Phase::None) {
                        Phase::Active(active) => Some(finish(active, IntervalKind::Active, now_ms)),
                        Phase::Idle => Some(Interval {
                            kind: IntervalKind::Idle,
                            app_id: None,
                            title: None,
                            window_id: None,
                            workspace_id: None,
                    project: None,
                            start_ms: now_ms.saturating_sub(state.idle_threshold_s as i64 * 1000),
                            end_ms: now_ms,
                        }),
                        _ => None,
                    };
                    state.phase = Phase::Active(ActiveSession {
                        app_id: window.app_id.clone(),
                        title: window.title.clone(),
                        window_id: Some(window.id.clone()),
                        workspace_id: window.workspace_id,
                        project: window.project.clone(),
                        start_ms: now_ms,
                    });
                    closed
                }
            }
        }
        Event::TitleChanged { window_id, title } => {
            // Title events also arrive for background windows. Only update
            // the remembered focus when it owns this title.
            if let Some(window) = &mut state.last_focus
                && window.id == window_id
            {
                window.title.clone_from(&title);
            }
            match &mut state.phase {
                Phase::Active(active)
                    if active.window_id.as_deref() == Some(window_id.as_str()) =>
                {
                    if now_ms - active.start_ms < FOCUS_FLICKER_MS {
                        // Flicker guard (see FocusChanged): a title change
                        // right after a switch must not close the young
                        // segment; only the title is refreshed in place.
                        active.title = title;
                        return None;
                    }
                    if !state.log_titles || active.title == title {
                        active.title = title;
                        return None;
                    }
                    // Title segmentation: close and reopen with the new title.
                    let old = state.phase.clone();
                    let Phase::Active(active) = &old else {
                        return None;
                    };
                    let closed = finish(active.clone(), IntervalKind::Active, now_ms);
                    state.phase = Phase::Active(ActiveSession {
                        app_id: active.app_id.clone(),
                        title,
                        window_id: active.window_id.clone(),
                        workspace_id: active.workspace_id,
                        project: active.project.clone(),
                        start_ms: now_ms,
                    });
                    Some(closed)
                }
                _ => None,
            }
        }
        Event::FocusClosed => {
            // Forget the focus even during idle/lock so resume cannot
            // resurrect a closed window.
            state.last_focus = None;
            if matches!(state.phase, Phase::Active(_)) {
                let closed = match std::mem::take(&mut state.phase) {
                    Phase::Active(active) => Some(finish(active, IntervalKind::Active, now_ms)),
                    _ => None,
                };
                state.phase = Phase::None;
                closed
            } else {
                None
            }
        }
        Event::Idled => match &state.phase {
            Phase::Active(_) => {
                let closed = match std::mem::take(&mut state.phase) {
                    Phase::Active(a) => Some(finish(a, IntervalKind::Active, now_ms)),
                    _ => None,
                };
                state.phase = Phase::Idle;
                closed
            }
            Phase::None => {
                state.phase = Phase::Idle;
                None
            }
            // Already idle, or locked (lock overrides idle): no-op.
            _ => None,
        },
        Event::Resumed => {
            if matches!(state.phase, Phase::Idle) {
                let focus = state.last_focus.clone();
                state.phase = match focus {
                    Some(w) => Phase::Active(ActiveSession {
                        app_id: w.app_id,
                        title: w.title,
                        window_id: Some(w.id),
                        workspace_id: w.workspace_id,
                        project: w.project,
                        start_ms: now_ms,
                    }),
                    None => Phase::None,
                };
            }
            None
        }
        Event::Locked => {
            if matches!(state.phase, Phase::Locked) {
                return None;
            }
            let closed = match std::mem::take(&mut state.phase) {
                Phase::Active(a) => Some(finish(a, IntervalKind::Active, now_ms)),
                Phase::Idle => Some(Interval {
                    kind: IntervalKind::Idle,
                    app_id: None,
                    title: None,
                    window_id: None,
                    workspace_id: None,
                    project: None,
                    start_ms: now_ms.saturating_sub(state.idle_threshold_s as i64 * 1000),
                    end_ms: now_ms,
                }),
                _ => None,
            };
            state.phase = Phase::Locked;
            closed
        }
        Event::Unlocked => {
            if matches!(state.phase, Phase::Locked) {
                let focus = state.last_focus.clone();
                state.phase = match focus {
                    Some(w) => Phase::Active(ActiveSession {
                        app_id: w.app_id,
                        title: w.title,
                        window_id: Some(w.id),
                        workspace_id: w.workspace_id,
                        project: w.project,
                        start_ms: now_ms,
                    }),
                    None => Phase::None,
                };
            }
            None
        }
        Event::Sleep => {
            // Close whatever is open; sleep time stays as a gap.
            match std::mem::take(&mut state.phase) {
                Phase::Active(a) => Some(finish(a, IntervalKind::Active, now_ms)),
                Phase::Idle => Some(Interval {
                    kind: IntervalKind::Idle,
                    app_id: None,
                    title: None,
                    window_id: None,
                    workspace_id: None,
                    project: None,
                    start_ms: now_ms.saturating_sub(state.idle_threshold_s as i64 * 1000),
                    end_ms: now_ms,
                }),
                Phase::Locked => Some(Interval {
                    kind: IntervalKind::Locked,
                    app_id: None,
                    title: None,
                    window_id: None,
                    workspace_id: None,
                    project: None,
                    start_ms: now_ms.saturating_sub(state.idle_threshold_s as i64 * 1000),
                    end_ms: now_ms,
                }),
                Phase::None => None,
            }
        }
        Event::Wake => None, // next focus / resume / unlock opens a session
    }
}

fn finish(active: ActiveSession, kind: IntervalKind, now_ms: i64) -> Interval {
    Interval {
        project: active.project,
        kind,
        app_id: Some(active.app_id),
        title: Some(active.title),
        window_id: active.window_id,
        workspace_id: active.workspace_id,
        start_ms: active.start_ms,
        end_ms: now_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracking() -> State {
        State::new(true, true, 300, 30)
    }

    fn window(id: &str, app: &str, title: &str) -> WindowRef {
        WindowRef {
            id: id.into(),
            app_id: app.into(),
            title: title.into(),
            workspace_id: Some(1),
            project: None,
        }
    }

    #[test]
    fn title_change_within_flicker_window_does_not_split() {
        let mut s = tracking();
        assert!(apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000).is_none());
        // A title flip 300ms after the segment opened only refreshes the
        // title; the segment keeps running.
        assert!(apply(&mut s, Event::TitleChanged { window_id: "1".into(), title: "B".into() }, 1300).is_none());
        // After the threshold the same change segments normally and the
        // closed interval carries the refreshed title.
        let closed = apply(&mut s, Event::TitleChanged { window_id: "1".into(), title: "C".into() }, 2600)
            .expect("post-threshold title change segments");
        assert_eq!((closed.start_ms, closed.end_ms), (1000, 2600));
        assert_eq!(closed.title.as_deref(), Some("B"));
    }

    #[test]
    fn focus_flicker_is_absorbed_into_one_segment() {
        let mut s = tracking();
        // Window 1 focused at t=0; the segment is young, so switches to
        // 2 and back to 1 within the threshold close nothing.
        assert!(apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000).is_none());
        assert!(apply(&mut s, Event::FocusChanged { window: window("2", "ed", "B") }, 1300).is_none());
        assert!(apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1600).is_none());

        // The next event AFTER the threshold closes ONE segment spanning
        // the whole storm, attributed to the last settled window.
        let closed = apply(&mut s, Event::FocusChanged { window: window("3", "cc", "C") }, 2600)
            .expect("storm collapses into one interval");
        assert_eq!((closed.start_ms, closed.end_ms), (1000, 2600));
        assert_eq!(closed.app_id.as_deref(), Some("ff"));
    }

    #[test]
    fn a_settled_switch_still_records_normally() {
        let mut s = tracking();
        assert!(apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000).is_none());
        // 2s after the segment opened: a real switch, not flicker.
        let closed = apply(&mut s, Event::FocusChanged { window: window("2", "ed", "B") }, 3100)
            .expect("settled switch closes");
        assert_eq!((closed.start_ms, closed.end_ms), (1000, 3100));
        assert_eq!(closed.app_id.as_deref(), Some("ff"));
        assert!(
            matches!(&s.phase, Phase::Active(a) if a.app_id == "ed"),
            "new segment opens"
        );
    }

    #[test]
    fn focus_opens_and_closes_active_interval() {
        let mut s = tracking();
        assert!(apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000).is_none());
        let closed = apply(&mut s, Event::FocusChanged { window: window("2", "ed", "B") }, 5000)
            .expect("first interval closed");
        assert_eq!(closed.kind, IntervalKind::Active);
        assert_eq!(closed.app_id.as_deref(), Some("ff"));
        assert_eq!(closed.start_ms, 1000);
        assert_eq!(closed.end_ms, 5000);
        assert_eq!(closed.title.as_deref(), Some("A"));
    }

    #[test]
    fn same_window_same_title_is_noop() {
        let mut s = tracking();
        apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000);
        assert!(apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 2000).is_none());
    }

    #[test]
    fn title_change_segments_when_log_titles() {
        let mut s = tracking();
        apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000);
        let closed =
            apply(&mut s, Event::TitleChanged { window_id: "1".into(), title: "B".into() }, 3000)
                .expect("segmented");
        assert_eq!(closed.title.as_deref(), Some("A"));
        let Phase::Active(active) = &s.phase else {
            panic!("expected active");
        };
        assert_eq!(active.title, "B");
        assert_eq!(active.start_ms, 3000);
    }

    #[test]
    fn title_change_merges_when_not_logging_titles() {
        let mut s = State::new(true, false, 300, 30);
        apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000);
        assert!(apply(&mut s, Event::TitleChanged { window_id: "1".into(), title: "B".into() }, 3000).is_none());
        let Phase::Active(active) = &s.phase else {
            panic!("expected active");
        };
        assert_eq!(active.title, "B");
        assert_eq!(active.start_ms, 1000);
    }

    #[test]
    fn idle_closes_active_and_resume_reopens_last_focus() {
        let mut s = tracking();
        apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000);
        let closed = apply(&mut s, Event::Idled, 10_000).expect("closed on idle");
        assert_eq!(closed.kind, IntervalKind::Active);
        assert!(matches!(s.phase, Phase::Idle));

        assert!(apply(&mut s, Event::Resumed, 12_000).is_none());
        let Phase::Active(active) = &s.phase else {
            panic!("expected active after resume");
        };
        assert_eq!(active.start_ms, 12_000);
        assert_eq!(active.app_id, "ff");
    }

    #[test]
    fn lock_overrides_idle_and_unlock_reopens() {
        let mut s = tracking();
        apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000);
        apply(&mut s, Event::Idled, 10_000);
        // Idled during lock is a no-op.
        apply(&mut s, Event::Idled, 11_000);
        let closed = apply(&mut s, Event::Locked, 12_000).expect("idle interval closed at lock");
        assert_eq!(closed.kind, IntervalKind::Idle);
        assert!(matches!(s.phase, Phase::Locked));

        apply(&mut s, Event::Idled, 13_000); // ignored while locked
        assert!(apply(&mut s, Event::Unlocked, 14_000).is_none());
        let Phase::Active(active) = &s.phase else {
            panic!("expected active after unlock");
        };
        assert_eq!(active.start_ms, 14_000);
    }

    #[test]
    fn sleep_closes_everything_and_leaves_gap() {
        let mut s = tracking();
        apply(&mut s, Event::Locked, 1000);
        let closed = apply(&mut s, Event::Sleep, 5000).expect("locked interval closed on sleep");
        assert_eq!(closed.kind, IntervalKind::Locked);
        assert!(matches!(s.phase, Phase::None));
        // Wake does not fabricate an interval.
        assert!(apply(&mut s, Event::Wake, 9000).is_none());
        assert!(matches!(s.phase, Phase::None));
    }

    #[test]
    fn disabled_consumes_everything() {
        let mut s = State::new(false, true, 300, 30);
        assert!(apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000).is_none());
        assert!(apply(&mut s, Event::Idled, 5000).is_none());
        assert!(apply(&mut s, Event::Locked, 6000).is_none());
        assert!(matches!(s.phase, Phase::None));
    }

    #[test]
    fn focus_closed_ends_interval() {
        let mut s = tracking();
        apply(&mut s, Event::FocusChanged { window: window("1", "ff", "A") }, 1000);
        let closed = apply(&mut s, Event::FocusClosed, 4000).expect("closed");
        assert_eq!(closed.end_ms, 4000);
        assert!(matches!(s.phase, Phase::None));
    }
}
