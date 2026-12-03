//! SearchResultListWidget -- scrollable, selectable list of app results.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;

use crate::widgets::app_result_row::{AppResultRowProps, AppResultRowWidget};

/// Output events from the search result list.
#[derive(Debug, Clone)]
pub enum SearchResultListOutput {
    /// An item was activated (clicked).
    Activated(usize),
}

/// Props for the search result list.
#[derive(Clone, PartialEq)]
pub struct SearchResultListProps {
    pub items: Vec<AppResultRowProps>,
    pub selected: usize,
}

/// Dumb widget: a vertical list of app result buttons with selection
/// highlighting. Rows are updated in place; rows beyond the new item count
/// are removed and missing rows appended (the vdom keys were positional, so
/// row N always maps to item N).
pub struct SearchResultListWidget {
    list: gtk::Box,
    rows: RefCell<Vec<(gtk::Button, AppResultRowWidget)>>,
    output: Callback<SearchResultListOutput>,
}

impl SearchResultListWidget {
    fn apply(&self, props: &SearchResultListProps) {
        let mut rows = self.rows.borrow_mut();
        // Grow.
        while rows.len() < props.items.len() {
            let index = rows.len();
            let item_props = &props.items[index];
            let row = AppResultRowWidget::build(item_props);
            let button = gtk::Button::new();
            button.set_hexpand(false);
            button.set_vexpand(false);
            button.set_child(Some(&row.widget()));
            let output = Rc::clone(&self.output);
            button.connect_clicked(move |_| {
                if let Some(ref cb) = *output.borrow() {
                    cb(SearchResultListOutput::Activated(index));
                }
            });
            self.list.append(&button);
            rows.push((button, row));
        }
        // Shrink.
        while rows.len() > props.items.len() {
            let (button, _) = rows.pop().expect("row present");
            self.list.remove(&button);
        }
        // Update contents + selection.
        for (index, item_props) in props.items.iter().enumerate() {
            rows[index].1.update(item_props);
            let selected = index == props.selected;
            let classes: &[&str] = if selected {
                &["app-result-btn", "selected"]
            } else {
                &["app-result-btn"]
            };
            rows[index].0.set_css_classes(classes);
        }
    }

    pub fn build(props: &SearchResultListProps) -> Self {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("search-result-list");
        list.set_hexpand(false);
        list.set_vexpand(false);

        let output: Callback<SearchResultListOutput> = Rc::new(RefCell::new(None));
        let this = Self {
            list,
            rows: RefCell::new(Vec::new()),
            output,
        };
        this.apply(props);
        this
    }

    pub fn update(&self, props: &SearchResultListProps) {
        self.apply(props);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.list.clone().upcast()
    }

    pub fn connect_output<F: Fn(SearchResultListOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
