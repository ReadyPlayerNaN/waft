//! The activity viewer window: one day at a time, navigable.
//!
//! Structure (ToolbarView):
//!   HeaderBar  [prev] [today] [next]  ... date label
//!   content:   summary stats -> per-app totals -> interval timeline
//!
//! Day navigation rebuilds the content; the queries are single indexed
//! SQLite reads, so a full rebuild per day switch is imperceptible and keeps
//! the view logic simple.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use chrono::{NaiveDate, TimeZone, Utc};

use crate::db::{self, DayData};
use crate::i18n::t;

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

pub struct ActivityViewerWindow {
    pub window: adw::ApplicationWindow,
}

impl ActivityViewerWindow {
    pub fn new(app: &adw::Application) -> Self {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title(t("viewer-title"))
            .default_width(560)
            .default_height(640)
            .build();

        let today = Utc::now().with_timezone(&chrono::Local).date_naive();
        let date = Rc::new(Cell::new(today));

        // --- header navigation ---
        let date_label = gtk::Label::builder()
            .css_classes(["heading", "osd"])
            .build();

        let prev_button = gtk::Button::from_icon_name("go-previous-symbolic");
        let next_button = gtk::Button::from_icon_name("go-next-symbolic-rtl");
        let today_button = gtk::Button::with_label(&t("viewer-today"));

        let header = gtk::HeaderBar::new();
        header.pack_start(&prev_button);
        header.pack_start(&today_button);
        header.pack_end(&next_button);
        header.set_title_widget(Some(&date_label));

        // --- scrollable content ---
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&scrolled));
        window.set_content(Some(&toolbar));

        let state = Rc::new(ViewState {
            date,
            today,
            date_label,
            next_button: next_button.clone(),
            scrolled,
        });

        {
            let state = state.clone();
            prev_button.connect_clicked(move |_| {
                state.set_date(state.date.get().pred_opt().expect("date before 262000 CE"));
            });
        }
        {
            let state = state.clone();
            today_button.connect_clicked(move |_| state.set_date(state.today));
        }
        {
            let state = state.clone();
            next_button.connect_clicked(move |_| {
                let next = state.date.get().succ_opt().expect("date after -262000 CE");
                if next <= state.today {
                    state.set_date(next);
                }
            });
        }

        state.set_date(today);

        Self { window }
    }
}

struct ViewState {
    date: Rc<Cell<NaiveDate>>,
    today: NaiveDate,
    date_label: gtk::Label,
    next_button: gtk::Button,
    scrolled: gtk::ScrolledWindow,
}

impl ViewState {
    fn set_date(&self, day: NaiveDate) {
        self.date.set(day);
        self.refresh();
    }

    fn refresh(&self) {
        let day = self.date.get();
        let data = db::load_day(day);

        // Header: localized weekday + numeric date; next is only enabled up
        // to today.
        self.date_label.set_text(&format!(
            "{} {}",
            t(&format!("viewer-weekday-{}", db::weekday_key_suffix(day))),
            day.format("%d.%m.%Y")
        ));
        self.next_button.set_sensitive(day < self.today);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .build();

        if !data.db_available {
            content.append(&empty_page(
                &t("viewer-no-database-title"),
                &t("viewer-no-database-body"),
            ));
        } else if data.intervals.is_empty() {
            content.append(&empty_page(
                &t("viewer-empty-title"),
                &t("viewer-empty-body"),
            ));
        } else {
            content.append(&summary_section(&data));
            content.append(&app_totals_section(&data));
            content.append(&timeline_section(&data));
        }

        // Replace the whole content on day switch.
        self.scrolled.set_child(Some(&content));
    }
}

fn empty_page(title: &str, body: &str) -> adw::StatusPage {
    adw::StatusPage::builder()
        .title(title)
        .description(body)
        .icon_name("x-office-calendar-symbolic")
        .build()
}

fn summary_section(data: &DayData) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();

    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(24)
        .halign(gtk::Align::Center)
        .margin_top(6)
        .margin_bottom(6)
        .build();

    for (ms, label_key, css) in [
        (data.active_ms, "viewer-stat-active", "success"),
        (data.idle_ms, "viewer-stat-idle", "warning"),
        (data.locked_ms, "viewer-stat-locked", "error"),
    ] {
        let block = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .halign(gtk::Align::Center)
            .build();
        let value = gtk::Label::builder()
            .label(fmt_duration(ms))
            .css_classes(["title-2"])
            .build();
        let label = gtk::Label::builder()
            .label(t(label_key))
            .css_classes(["dim-label"])
            .build();
        block.append(&value);
        block.append(&label);
        block.add_css_class(css);
        row.append(&block);
    }

    group.add(&row);
    group
}

fn app_totals_section(data: &DayData) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(t("viewer-apps-title"))
        .build();

    for (app, ms) in &data.app_totals {
        let row = adw::ActionRow::builder().title(app).build();
        row.add_suffix(&gtk::Label::builder()
            .label(fmt_duration(*ms))
            .css_classes(["dim-label", "numeric"])
            .build());
        group.add(&row);
    }

    group
}

fn timeline_section(data: &DayData) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(t("viewer-timeline-title"))
        .build();

    for row_data in &data.intervals {
        let row = adw::ActionRow::new();

        // Kind badge carries the colour coding.
        let kind_key = format!("viewer-kind-{}", row_data.kind);
        let badge = gtk::Label::builder()
            .label(t(&kind_key))
            .css_classes(["caption", "bold"])
            .valign(gtk::Align::Center)
            .build();
        badge.add_css_class(match row_data.kind.as_str() {
            "active" => "success",
            "idle" => "warning",
            "locked" => "error",
            _ => "dim-label",
        });
        row.add_prefix(&badge);

        let range = format!(
            "{} – {}",
            fmt_clock(row_data.start_ms),
            fmt_clock(row_data.end_ms)
        );
        let description = match (&row_data.app_id, &row_data.title) {
            (Some(app), Some(title)) => format!("{app} · {title}"),
            (Some(app), None) => app.clone(),
            _ => String::new(),
        };
        row.set_title(&range);
        if !description.is_empty() {
            row.add_suffix(&gtk::Label::builder()
                .label(&description)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label"])
                .build());
        }

        group.add(&row);
    }

    group
}
