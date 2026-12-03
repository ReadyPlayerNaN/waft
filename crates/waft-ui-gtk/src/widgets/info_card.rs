//! Info card widget.
//!
//! A card with icon, title, and optional description.
//! Layout: `[Icon 32x32] [Title (bold) / Description (dim)]`

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::icons::{Icon, IconWidget};
use crate::widget_base::WidgetBase;

/// Properties for the info card.
#[derive(Clone, PartialEq, Debug)]
pub struct InfoCardProps {
    pub icon: String,
    pub title: String,
    pub description: Option<String>,
}

/// Dumb widget internals: built once, updated in place.
struct InfoCardInner {
    root: gtk::Box,
    icon: IconWidget,
    title: gtk::Label,
    description: gtk::Label,
}

impl InfoCardInner {
    fn build(props: &InfoCardProps) -> Self {
        let icon = IconWidget::with_fallback(&[Icon::parse(&props.icon)], 32, true);

        let title = gtk::Label::new(Some(&props.title));
        title.add_css_class("title-3");
        title.set_xalign(0.0);
        title.set_hexpand(false);

        // Always created; visibility tracks `description` so updates can
        // toggle it in place (the keyed reconciler added/removed it before).
        let description = gtk::Label::new(
            Some(props.description.as_deref().unwrap_or_default()),
        );
        description.add_css_class("dim-label");
        description.set_xalign(0.0);
        description.set_hexpand(false);
        description.set_visible(props.description.is_some());

        let labels_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        labels_box.set_valign(gtk::Align::Center);
        labels_box.set_hexpand(false);
        labels_box.set_vexpand(false);
        labels_box.append(&title);
        labels_box.append(&description);

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.set_hexpand(false);
        root.set_vexpand(false);
        root.append(icon.widget());
        root.append(&labels_box);

        Self {
            root,
            icon,
            title,
            description,
        }
    }

    fn apply(&self, props: &InfoCardProps) {
        self.icon.update_icon(&[Icon::parse(&props.icon)]);
        self.title.set_text(&props.title);
        self.description
            .set_text(props.description.as_deref().unwrap_or_default());
        self.description.set_visible(props.description.is_some());
    }
}

/// Wrapper providing the stateful interface over [`InfoCardInner`].
#[derive(Clone)]
pub struct InfoCardWidget {
    inner: Rc<InfoCardInner>,
    props: Rc<RefCell<InfoCardProps>>,
}

impl InfoCardWidget {
    /// Create a new info card widget.
    pub fn new(icon: &str, title: &str, description: Option<&str>) -> Self {
        let props = InfoCardProps {
            icon: icon.to_string(),
            title: title.to_string(),
            description: description.map(std::string::ToString::to_string),
        };
        Self {
            inner: Rc::new(InfoCardInner::build(&props)),
            props: Rc::new(RefCell::new(props)),
        }
    }

    /// Update the icon.
    pub fn set_icon(&self, icon: &str) {
        let mut props = self.props.borrow_mut();
        props.icon = icon.to_string();
        self.inner.apply(&props);
    }

    /// Update the title text.
    pub fn set_title(&self, title: &str) {
        let mut props = self.props.borrow_mut();
        props.title = title.to_string();
        self.inner.apply(&props);
    }

    /// Update the description text and visibility.
    pub fn set_description(&self, description: Option<&str>) {
        let mut props = self.props.borrow_mut();
        props.description = description.map(std::string::ToString::to_string);
        self.inner.apply(&props);
    }

    /// Get a reference to the root widget.
    pub fn widget(&self) -> gtk::Widget {
        self.inner.root.clone().upcast()
    }
}

impl WidgetBase for InfoCardWidget {
    fn widget(&self) -> gtk::Widget {
        InfoCardWidget::widget(self)
    }
}
