//! Progress bar widget.
//!
//! Semantics carried over from the vdom reconciler's progress-bar entry:
//! fraction, a replaced (not appended) CSS class list, and explicit visibility.

use gtk::prelude::*;

use crate::widget_base::WidgetBase;

/// Dumb widget: built once, updated in place, no output events.
pub struct ProgressBar {
    bar: gtk::ProgressBar,
}

impl ProgressBar {
    pub fn build(fraction: f64, css_classes: &[&str], visible: bool) -> Self {
        let bar = gtk::ProgressBar::new();
        let this = Self { bar };
        this.apply(fraction, css_classes, visible);
        this
    }

    fn apply(&self, fraction: f64, css_classes: &[&str], visible: bool) {
        self.bar.set_fraction(fraction);
        self.bar.set_css_classes(css_classes);
        self.bar.set_visible(visible);
    }

    pub fn update(&self, fraction: f64, css_classes: &[&str], visible: bool) {
        self.apply(fraction, css_classes, visible);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.bar.clone().upcast()
    }
}

impl WidgetBase for ProgressBar {
    fn widget(&self) -> gtk::Widget {
        ProgressBar::widget(self)
    }
}
