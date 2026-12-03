//! Day cell widget for the calendar month grid.
//!
//! A presentational widget that renders a single day in the calendar.
//! Shows the day number, up to 3 event dots, and visual states for
//! today, selected, and other-month days.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;

/// Input properties for a day cell.
#[derive(Clone, PartialEq)]
pub struct DayCellProps {
    /// Day number (1-31).
    pub day: u32,
    /// Whether this day belongs to the currently viewed month.
    pub current_month: bool,
    /// Whether this day is today.
    pub today: bool,
    /// Whether this day is currently selected.
    pub selected: bool,
    /// Number of events on this day (dots shown for up to 3).
    pub event_count: usize,
}

/// Output events emitted by the day cell.
pub enum DayCellOutput {
    /// The day was clicked. Contains the day number.
    #[allow(dead_code)]
    Clicked(u32),
}

/// Static dumb widget: built once from props; clicks emit
/// [`DayCellOutput::Clicked`].
pub struct DayCellComponent {
    button: gtk::Button,
    output: Callback<DayCellOutput>,
}

impl DayCellComponent {
    pub fn build(props: &DayCellProps) -> Self {
        let output: Callback<DayCellOutput> = Rc::new(RefCell::new(None));

        // Dots row (up to 3 small boxes with calendar-event-dot class).
        let dot_count = props.event_count.min(3);
        let dots = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        dots.set_halign(gtk::Align::Center);
        dots.set_hexpand(false);
        dots.set_vexpand(false);
        for _ in 0..dot_count {
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.add_css_class("calendar-event-dot");
            dot.set_hexpand(false);
            dot.set_vexpand(false);
            dots.append(&dot);
        }

        // Content: day label + dots.
        let day_label = gtk::Label::new(Some(&props.day.to_string()));
        day_label.set_xalign(0.5);
        day_label.set_hexpand(false);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
        content.set_halign(gtk::Align::Center);
        content.set_valign(gtk::Align::Center);
        content.set_hexpand(false);
        content.set_vexpand(false);
        content.append(&day_label);
        content.append(&dots);

        // CSS classes (the reconciler replaced the full class list).
        let button = gtk::Button::new();
        let mut classes = vec!["calendar-day-cell"];
        if props.today {
            classes.push("today");
        }
        if props.selected {
            classes.push("selected");
        }
        if !props.current_month {
            classes.push("other-month");
        }
        if props.event_count > 0 {
            classes.push("has-events");
        }
        button.set_css_classes(&classes);
        button.set_hexpand(false);
        button.set_vexpand(false);
        button.set_child(Some(&content));

        let output_for_click = Rc::clone(&output);
        let day = props.day;
        button.connect_clicked(move |_| {
            if let Some(ref cb) = *output_for_click.borrow() {
                cb(DayCellOutput::Clicked(day));
            }
        });

        Self { button, output }
    }

    pub fn widget(&self) -> gtk::Widget {
        self.button.clone().upcast()
    }

    pub fn connect_output<F: Fn(DayCellOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
