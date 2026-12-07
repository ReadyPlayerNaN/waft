//! Calendar agenda component with expandable cards and smart features.
//!
//! Subscribes to `calendar-event` entities and renders them as sophisticated
//! cards with expandable details, attendee lists, meeting link buttons, and
//! past/ongoing event detection.
//!
//! When a date is selected in the calendar grid, the agenda filters to that
//! single day only. When no date is selected, it shows today+tomorrow events.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use chrono::NaiveDate;
use gtk::prelude::*;

use waft_protocol::Urn;
use waft_protocol::entity;

use crate::calendar_selection::CalendarSelectionStore;
use crate::menu_state::{MenuOp, MenuStore};
use crate::ui::agenda::agenda_card::{AgendaCard, AgendaCardOutput};
use waft_client::EntityStore;

/// A held reference to a rebuild callback, used to break reference cycles.
type RebuildHolder = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Displays upcoming calendar events with sophisticated UI.
///
/// Features:
/// - Expandable cards with location, attendees, description
/// - Past events are dimmed, ongoing events highlighted
/// - "Now" divider separates past from current/future
/// - Show/hide past events toggle with animation
/// - Smart meeting buttons (1 link = button, 2+ = popover)
/// - Incremental HashMap-based updates (no full rebuild)
/// - Future events grouped by day with date section headers
/// - Calendar selection filtering: single-day or today+tomorrow
pub struct AgendaComponent {
    container: gtk::Box,
    #[allow(dead_code)]
    content_box: gtk::Box,
    #[allow(dead_code)]
    empty_label: gtk::Label,
    #[allow(dead_code)]
    past_revealer: gtk::Revealer,
    #[allow(dead_code)]
    past_box: gtk::Box,
    show_past_btn: gtk::ToggleButton,
    show_tomorrow_btn: gtk::ToggleButton,
    /// Map of occurrence keys to card widgets
    #[allow(dead_code)]
    event_cards: Rc<RefCell<HashMap<String, Rc<AgendaCard>>>>,
    #[allow(dead_code)]
    now_divider: RefCell<Option<gtk::Separator>>,
    _store: Rc<EntityStore>,
    _menu_store: Rc<MenuStore>,
    _selection_store: Rc<CalendarSelectionStore>,
    _refresh_holder: RebuildHolder,
    _timer_source: Rc<RefCell<Option<glib::SourceId>>>,
}

/// Returns seconds until local midnight (minimum 1).
fn secs_until_next_midnight() -> u64 {
    let now = chrono::Local::now();
    let tomorrow = (now.date_naive() + chrono::Duration::days(1))
        .and_hms_opt(0, 0, 0)
        .expect("midnight is always valid")
        .and_local_timezone(chrono::Local)
        .earliest()
        .expect("tomorrow midnight is a valid local time");
    (tomorrow.timestamp() - now.timestamp()).max(1) as u64
}

/// Returns seconds until the next display-relevant change: whichever comes first --
/// an event start, an event end, or local midnight.
fn next_boundary_secs(future_events: &[(Urn, entity::calendar::CalendarEvent)]) -> u64 {
    let now = chrono::Local::now().timestamp();
    let midnight = secs_until_next_midnight();
    future_events
        .iter()
        .flat_map(|(_, e)| [e.start_time, e.end_time])
        .filter(|&t| t > now)
        .min()
        .map(|t| ((t - now).max(1) as u64).min(midnight))
        .unwrap_or(midnight)
}

/// Keep one card per iCalendar occurrence without merging source-owned entities.
fn sort_and_deduplicate(events: &mut Vec<(Urn, entity::calendar::CalendarEvent)>) {
    // Source-qualified URN breaks ties deterministically across store rebuilds.
    events.sort_by(|(ua, a), (ub, b)| {
        (a.start_time, a.end_time, ua.as_str()).cmp(&(b.start_time, b.end_time, ub.as_str()))
    });
    let before = events.len();
    let mut seen = std::collections::HashSet::new();
    events.retain(|(_, e)| e.uid.is_empty() || seen.insert((e.uid.clone(), e.start_time)));
    if events.len() != before {
        log::info!("[agenda] deduplicated {} -> {} occurrences", before, events.len());
    }
}

fn use_selected_mode(selected_date: Option<NaiveDate>, today_date: NaiveDate) -> bool {
    selected_date.is_some_and(|d| d != today_date)
}

fn filter_window(
    selected_date: Option<NaiveDate>,
    local_now: chrono::DateTime<chrono::Local>,
    show_tomorrow: bool,
) -> (i64, i64) {
    if let Some(date) = selected_date {
        let start = date
            .and_hms_opt(0, 0, 0)
            .expect("midnight is always valid")
            .and_local_timezone(chrono::Local)
            .earliest()
            .unwrap_or(local_now)
            .timestamp();
        let end = (date + chrono::Duration::days(1))
            .and_hms_opt(0, 0, 0)
            .expect("midnight is always valid")
            .and_local_timezone(chrono::Local)
            .earliest()
            .unwrap_or(local_now)
            .timestamp();
        return (start, end);
    }

    let today_midnight = local_now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .expect("midnight is always valid");
    let start_of_today = today_midnight
        .and_local_timezone(chrono::Local)
        .earliest()
        .unwrap_or(local_now)
        .timestamp();
    let day_span = if show_tomorrow { 2 } else { 1 };
    let end_date = (local_now.date_naive() + chrono::Duration::days(day_span))
        .and_hms_opt(0, 0, 0)
        .expect("midnight is always valid");
    let end = end_date
        .and_local_timezone(chrono::Local)
        .earliest()
        .unwrap_or(local_now)
        .timestamp();
    (start_of_today, end)
}

impl AgendaComponent {
    pub fn new(
        store: &Rc<EntityStore>,
        menu_store: &Rc<MenuStore>,
        selection_store: &Rc<CalendarSelectionStore>,
        show_header: bool,
    ) -> Self {
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["agenda-container"])
            .build();

        // Header row: title + show-past toggle
        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();

        let header_label = gtk::Label::builder()
            .label(crate::i18n::t("agenda-title"))
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["title-3", "agenda-header"])
            .build();

        let show_past_btn = gtk::ToggleButton::builder()
            .icon_name("task-past-due-symbolic")
            .tooltip_text(crate::i18n::t("agenda-hide-past-tooltip"))
            .css_classes(["agenda-show-past-pill"])
            .active(false) // Start with past events hidden
            .build();
        let show_tomorrow_btn = gtk::ToggleButton::builder()
            .icon_name("media-seek-forward-symbolic")
            .tooltip_text(crate::i18n::t("agenda-show-tomorrow-tooltip"))
            .css_classes(["agenda-show-past-pill"])
            .active(false)
            .build();

        header.append(&header_label);
        header.append(&show_past_btn);
        header.append(&show_tomorrow_btn);

        // Revealer for past events with slide-down animation
        let past_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();

        let past_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(200)
            .reveal_child(false) // Start collapsed (past hidden)
            .build();
        past_revealer.set_child(Some(&past_box));

        // Content box for current/future events
        let content_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();

        // Empty state label
        let empty_label = gtk::Label::builder()
            .label(crate::i18n::t("agenda-empty"))
            .xalign(0.0)
            .css_classes(["dim-label", "agenda-empty"])
            .visible(false)
            .build();

        if show_header {
            container.append(&header);
        }
        container.append(&past_revealer);
        container.append(&content_box);
        container.append(&empty_label);

        content_box.set_visible(false);

        let event_cards: Rc<RefCell<HashMap<String, Rc<AgendaCard>>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let show_tomorrow = Rc::new(Cell::new(false));

        // Toggle past events visibility
        let past_revealer_toggle = past_revealer.clone();
        let past_box_toggle = past_box.clone();
        let content_box_toggle = content_box.clone();
        let empty_label_toggle = empty_label.clone();
        show_past_btn.connect_toggled(move |btn| {
            let show_past = btn.is_active();
            past_revealer_toggle.set_reveal_child(show_past);

            // Update tooltip
            if show_past {
                btn.set_tooltip_text(Some(&crate::i18n::t("agenda-hide-past-tooltip")));
                if past_box_toggle.first_child().is_some() {
                    empty_label_toggle.set_visible(false);
                }
            } else {
                btn.set_tooltip_text(Some(&crate::i18n::t("agenda-show-past-tooltip")));

                // If hiding past and no future events, show empty label
                if content_box_toggle.first_child().is_none() {
                    content_box_toggle.set_visible(false);
                    empty_label_toggle.set_visible(true);
                }
            }
        });

        // Toggle tomorrow events visibility
        {
            let show_tomorrow_state = show_tomorrow.clone();
            show_tomorrow_btn.connect_toggled(move |btn| {
                let enabled = btn.is_active();
                show_tomorrow_state.set(enabled);
                if enabled {
                    btn.set_tooltip_text(Some(&crate::i18n::t("agenda-hide-tomorrow-tooltip")));
                } else {
                    btn.set_tooltip_text(Some(&crate::i18n::t("agenda-show-tomorrow-tooltip")));
                }
            });
        }

        // Subscribe to MenuStore for expansion state sync
        let event_cards_menu = event_cards.clone();
        let menu_store_sync = menu_store.clone();
        menu_store.subscribe(move || {
            let cards = event_cards_menu.borrow();
            let state = menu_store_sync.get_state();

            for card in cards.values() {
                let should_be_open = state
                    .active_menu_id
                    .as_ref()
                    .map(|id| id == card.menu_id())
                    .unwrap_or(false);
                card.set_expanded(should_be_open);
            }
        });

        // Timer source -- stores the pending SourceId so we can cancel it before re-arming.
        let timer_source: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::new(RefCell::new(None));

        // Holder that lets the timer callback call back into `rebuild` without a strong cycle.
        // `rebuild` holds a Weak to this; this holds a Strong to `rebuild`.
        let rebuild_holder: RebuildHolder = Rc::new(RefCell::new(None));

        // Shared rebuild closure for both entity and selection subscriptions
        let rebuild = {
            let store_ref = store.clone();
            let event_cards_ref = event_cards.clone();
            let past_box_ref = past_box.clone();
            let content_box_ref = content_box.clone();
            let empty_label_ref = empty_label.clone();
            let menu_store_ref = menu_store.clone();
            let selection_store_ref = selection_store.clone();
            let now_divider = Rc::new(RefCell::new(None::<gtk::Separator>));
            let show_tomorrow_ref = show_tomorrow.clone();

            // Timer captures
            let store_ref_timer = store.clone();
            let timer_source_ref = timer_source.clone();
            let rebuild_holder_weak = Rc::downgrade(&rebuild_holder);

            Rc::new(move || {
                let selected_date = selection_store_ref.get_state().selected_date;
                Self::update_events(
                    &store_ref,
                    &event_cards_ref,
                    &past_box_ref,
                    &content_box_ref,
                    &empty_label_ref,
                    &menu_store_ref,
                    &now_divider,
                    selected_date,
                    show_tomorrow_ref.get(),
                );

                // --- sleep-to-deadline timer ---
                // Compute future events to find next boundary.
                let now = chrono::Local::now().timestamp();
                let all: Vec<(Urn, entity::calendar::CalendarEvent)> =
                    store_ref_timer.get_entities_typed(entity::calendar::ENTITY_TYPE);
                let future_events: Vec<_> =
                    all.into_iter().filter(|(_, e)| e.end_time > now).collect();
                let secs = next_boundary_secs(&future_events);

                // Cancel the previous timer, arm a new one-shot timer.
                let mut timer = timer_source_ref.borrow_mut();
                if let Some(id) = timer.take() {
                    id.remove();
                }
                let holder_weak = rebuild_holder_weak.clone();
                let ts = timer_source_ref.clone();
                *timer = Some(gtk::glib::timeout_add_seconds_local(
                    secs as u32,
                    move || {
                        ts.borrow_mut().take(); // clear our own SourceId
                        if let Some(holder) = holder_weak.upgrade()
                            && let Some(rebuild_fn) = &*holder.borrow()
                        {
                            rebuild_fn();
                        }
                        gtk::glib::ControlFlow::Break
                    },
                ));
            }) as Rc<dyn Fn()>
        };

        // Connect holder -> rebuild (after the closure is built).
        *rebuild_holder.borrow_mut() = Some(rebuild.clone());

        // Subscribe to calendar events
        let rebuild_entity = rebuild.clone();
        store.subscribe_type(entity::calendar::ENTITY_TYPE, move || {
            rebuild_entity();
        });

        // Subscribe to calendar selection changes
        let rebuild_selection = rebuild.clone();
        selection_store.subscribe(move || {
            rebuild_selection();
        });

        let rebuild_tomorrow = rebuild.clone();
        show_tomorrow_btn.connect_toggled(move |_| {
            rebuild_tomorrow();
        });

        // Arm the first sleep-to-deadline timer via idle so all subscriptions
        // are registered before we read entity state.
        let rebuild_init = rebuild.clone();
        gtk::glib::idle_add_local_once(move || {
            rebuild_init();
        });

        Self {
            container,
            content_box,
            empty_label,
            past_revealer,
            past_box,
            show_past_btn,
            show_tomorrow_btn,
            event_cards,
            now_divider: RefCell::new(None),
            _store: store.clone(),
            _menu_store: menu_store.clone(),
            _selection_store: selection_store.clone(),
            _refresh_holder: rebuild_holder,
            _timer_source: timer_source,
        }
    }

    /// Update event display based on current entities and optional date filter.
    ///
    /// Two modes:
    /// - **No selection** (today+tomorrow): Past/future split with revealer and
    ///   day group headers ("Today", "Tomorrow").
    /// - **Date selected**: Flat chronological list of ALL events for that day in
    ///   `content_box`. Past events are dimmed, ongoing highlighted, but no
    ///   past/future split. The past revealer is unused.
    #[allow(clippy::too_many_arguments)]
    fn update_events(
        store: &Rc<EntityStore>,
        event_cards: &Rc<RefCell<HashMap<String, Rc<AgendaCard>>>>,
        past_box: &gtk::Box,
        content_box: &gtk::Box,
        empty_label: &gtk::Label,
        menu_store: &Rc<MenuStore>,
        now_divider: &Rc<RefCell<Option<gtk::Separator>>>,
        selected_date: Option<NaiveDate>,
        show_tomorrow: bool,
    ) {
        let entities: Vec<(Urn, entity::calendar::CalendarEvent)> =
            store.get_entities_typed(entity::calendar::ENTITY_TYPE);

        let local_now = chrono::Local::now();
        let now = local_now.timestamp();
        let today_date = local_now.date_naive();
        let effective_selected_date = if selected_date == Some(today_date) {
            None
        } else {
            selected_date
        };

        // Determine time window based on selection
        let (filter_start, filter_end) =
            filter_window(effective_selected_date, local_now, show_tomorrow);

        log::info!(
            "[agenda] filter window: [{}, {}), {} total entities",
            chrono::DateTime::from_timestamp(filter_start, 0)
                .map(|dt| dt
                    .with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string())
                .unwrap_or_default(),
            chrono::DateTime::from_timestamp(filter_end, 0)
                .map(|dt| dt
                    .with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string())
                .unwrap_or_default(),
            entities.len()
        );
        let mut entities: Vec<_> = entities
            .into_iter()
            .filter(|(_, event)| {
                let passes = event.start_time < filter_end && event.end_time > filter_start;
                if !passes {
                    let start = chrono::DateTime::from_timestamp(event.start_time, 0)
                        .map(|dt| {
                            dt.with_timezone(&chrono::Local)
                                .format("%Y-%m-%d %H:%M")
                                .to_string()
                        })
                        .unwrap_or_default();
                    log::info!(
                        "[agenda] filtered out {:?} starting {}",
                        event.summary,
                        start
                    );
                }
                passes
            })
            .collect();

        sort_and_deduplicate(&mut entities);

        // Clear containers
        while let Some(child) = past_box.first_child() {
            past_box.remove(&child);
        }
        while let Some(child) = content_box.first_child() {
            content_box.remove(&child);
        }

        // Handle empty state
        if entities.is_empty() {
            content_box.set_visible(false);
            empty_label.set_visible(true);
            event_cards.borrow_mut().clear();
            *now_divider.borrow_mut() = None;
            return;
        }

        empty_label.set_visible(false);

        let mut cards_map = event_cards.borrow_mut();
        let mut new_cards = HashMap::new();

        // Treat selecting today the same as no selection (shows today+tomorrow
        // with past/future split, identical to the default view).
        let use_selected_mode = use_selected_mode(selected_date, today_date);

        if use_selected_mode {
            // --- Selected date mode: flat chronological list in content_box ---
            // No past/future split, no day headers, no revealer usage.
            *now_divider.borrow_mut() = None;

            for (urn, event) in &entities {
                let occurrence_key = urn.to_string();
                let is_past = event.end_time <= now;
                let is_ongoing = event.start_time <= now && now < event.end_time;

                let card = Rc::new(AgendaCard::new(urn, event, is_past, is_ongoing, menu_store));

                let menu_store_toggle = menu_store.clone();
                card.connect_output(move |AgendaCardOutput::ToggleExpand(menu_id)| {
                    menu_store_toggle.emit(MenuOp::OpenMenu(menu_id));
                });

                content_box.append(&card.root);
                new_cards.insert(occurrence_key, card);
            }

            content_box.set_visible(true);
        } else {
            // --- Default mode: today+tomorrow with past/future split ---
            let (past_events, future_events): (Vec<_>, Vec<_>) = entities
                .into_iter()
                .partition(|(_, event)| event.end_time <= now);

            // Render past events into past_box (inside revealer)
            for (urn, event) in &past_events {
                let occurrence_key = urn.to_string();

                let card = Rc::new(AgendaCard::new(urn, event, true, false, menu_store));

                let menu_store_toggle = menu_store.clone();
                card.connect_output(move |AgendaCardOutput::ToggleExpand(menu_id)| {
                    menu_store_toggle.emit(MenuOp::OpenMenu(menu_id));
                });

                past_box.append(&card.root);
                new_cards.insert(occurrence_key, card);
            }

            // Add "now" divider if we have both past and future events
            if !past_events.is_empty() && !future_events.is_empty() {
                let divider = gtk::Separator::builder()
                    .orientation(gtk::Orientation::Horizontal)
                    .css_classes(["agenda-divider-now"])
                    .build();
                past_box.append(&divider);
                *now_divider.borrow_mut() = Some(divider);
            } else {
                *now_divider.borrow_mut() = None;
            }

            // Group future events by calendar day
            let tomorrow_date = today_date + chrono::Duration::days(1);

            let mut day_groups: Vec<(
                chrono::NaiveDate,
                Vec<(&Urn, &entity::calendar::CalendarEvent)>,
            )> = Vec::new();

            for (urn, event) in &future_events {
                let event_date = chrono::DateTime::from_timestamp(event.start_time, 0)
                    .map(|dt| dt.with_timezone(&chrono::Local).date_naive())
                    .unwrap_or(today_date);

                if let Some(group) = day_groups.iter_mut().find(|(date, _)| *date == event_date) {
                    group.1.push((urn, event));
                } else {
                    day_groups.push((event_date, vec![(urn, event)]));
                }
            }

            // Render future events grouped by day
            for (date, day_events) in &day_groups {
                let day_label_text = if *date == today_date {
                    crate::i18n::t("agenda-today")
                } else if *date == tomorrow_date {
                    crate::i18n::t("agenda-tomorrow")
                } else {
                    date.format("%A, %b %e").to_string()
                };

                let day_label = gtk::Label::builder()
                    .label(&day_label_text)
                    .xalign(0.0)
                    .css_classes(["dim-label", "agenda-day-header"])
                    .build();
                content_box.append(&day_label);

                for (urn, event) in day_events {
                    let occurrence_key = urn.to_string();
                    let is_ongoing = event.start_time <= now && now < event.end_time;

                    let card = Rc::new(AgendaCard::new(urn, event, false, is_ongoing, menu_store));

                    let menu_store_toggle = menu_store.clone();
                    card.connect_output(move |AgendaCardOutput::ToggleExpand(menu_id)| {
                        menu_store_toggle.emit(MenuOp::OpenMenu(menu_id));
                    });

                    content_box.append(&card.root);
                    new_cards.insert(occurrence_key, card);
                }
            }

            content_box.set_visible(!future_events.is_empty());
        }

        // Update cards map
        *cards_map = new_cards;
    }

    pub fn past_events_button(&self) -> &gtk::ToggleButton {
        &self.show_past_btn
    }

    pub fn tomorrow_events_button(&self) -> &gtk::ToggleButton {
        &self.show_tomorrow_btn
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.container.upcast_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use waft_protocol::{Urn, entity};

    fn make_event(end_offset_secs: i64) -> (Urn, entity::calendar::CalendarEvent) {
        let now = chrono::Local::now().timestamp();
        let event = entity::calendar::CalendarEvent {
            uid: "test-uid".to_string(),
            source_uid: "fixture".into(),
            summary: "Test event".to_string(),
            start_time: now - 3600,
            end_time: now + end_offset_secs,
            all_day: false,
            description: None,
            location: None,
            attendees: vec![],
        };
        let urn = Urn::new("eds", entity::calendar::ENTITY_TYPE, "test-uid@0");
        (urn, event)
    }

    #[test]
    fn agenda_collapses_shared_occurrences_but_keeps_repeats_and_unrelated_events() {
        let (urn, event) = make_event(300);
        let mut copy = event.clone();
        copy.source_uid = "second-calendar".into();
        let mut repeat = event.clone();
        repeat.start_time += 86400;
        repeat.end_time += 86400;
        let mut unrelated = event.clone();
        unrelated.uid = "different-event".into();
        let entry = |id, e| (Urn::new("eds", entity::calendar::ENTITY_TYPE, id), e);
        let mut events = vec![
            entry("z-copy", copy),
            entry("other", unrelated.clone()),
            entry("next", repeat.clone()),
            (urn.clone(), event.clone()),
        ];
        sort_and_deduplicate(&mut events);
        assert_eq!(
            events,
            vec![
                entry("other", unrelated),
                (urn, event),
                entry("next", repeat)
            ]
        );
    }

    #[test]
    fn secs_until_next_midnight_is_positive() {
        let secs = secs_until_next_midnight();
        assert!(secs > 0, "must be at least 1 second");
        assert!(secs <= 86401, "must be at most one day + 1 second clamp");
    }

    #[test]
    fn next_boundary_no_events_returns_midnight() {
        let result = next_boundary_secs(&[]);
        let midnight = secs_until_next_midnight();
        assert_eq!(result, midnight);
    }

    #[test]
    fn next_boundary_event_before_midnight_returns_event_end() {
        // Event ending in 5 minutes
        let (urn, event) = make_event(300);
        let result = next_boundary_secs(&[(urn, event)]);
        assert!(result <= 300, "should be at most 300s, got {result}");
        assert!(result > 0, "must be at least 1 second");
    }

    #[test]
    fn next_boundary_event_start_before_end_wakes_on_start() {
        let now = chrono::Local::now().timestamp();
        let event = entity::calendar::CalendarEvent {
            uid: "future-uid".to_string(),
            source_uid: "fixture".into(),
            summary: "Future event".to_string(),
            start_time: now + 120,
            end_time: now + 600,
            all_day: false,
            description: None,
            location: None,
            attendees: vec![],
        };
        let urn = Urn::new("eds", entity::calendar::ENTITY_TYPE, "future-uid@0");
        let result = next_boundary_secs(&[(urn, event)]);
        assert!(result <= 120, "should wake on start boundary, got {result}");
    }

    #[test]
    fn next_boundary_event_after_midnight_returns_midnight() {
        // Event ending 26 hours from now (past tomorrow midnight)
        let (urn, event) = make_event(26 * 3600);
        let result = next_boundary_secs(&[(urn, event)]);
        let midnight = secs_until_next_midnight();
        assert_eq!(result, midnight, "should sleep to midnight, not past it");
    }

    #[test]
    fn next_boundary_picks_earliest_future_event() {
        let event_far = make_event(26 * 3600);
        let event_near = make_event(120); // 2 minutes
        let result = next_boundary_secs(&[event_far, event_near]);
        assert!(result <= 120);
        assert!(result > 0);
    }

    #[test]
    fn default_mode_excludes_tomorrow_when_toggle_is_off() {
        let now = chrono::Local::now();
        let (start, end) = filter_window(None, now, false);
        let today_midnight = now
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .expect("midnight is always valid")
            .and_local_timezone(chrono::Local)
            .earliest()
            .unwrap_or(now)
            .timestamp();
        let tomorrow_midnight = (now.date_naive() + chrono::Duration::days(1))
            .and_hms_opt(0, 0, 0)
            .expect("midnight is always valid")
            .and_local_timezone(chrono::Local)
            .earliest()
            .unwrap_or(now)
            .timestamp();
        assert_eq!(start, today_midnight);
        assert_eq!(end, tomorrow_midnight);
    }

    #[test]
    fn default_mode_includes_tomorrow_when_toggle_is_on() {
        let now = chrono::Local::now();
        let (_start, end) = filter_window(None, now, true);
        let day_after_tomorrow = (now.date_naive() + chrono::Duration::days(2))
            .and_hms_opt(0, 0, 0)
            .expect("midnight is always valid")
            .and_local_timezone(chrono::Local)
            .earliest()
            .unwrap_or(now)
            .timestamp();
        assert_eq!(end, day_after_tomorrow);
    }

    #[test]
    fn selecting_today_uses_default_mode() {
        let today = chrono::Local::now().date_naive();
        assert!(!use_selected_mode(Some(today), today));
    }
}
