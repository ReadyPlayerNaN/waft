//! DropZone widget - insertion target for drag-and-drop.
//!
//! Shows where an item will be inserted when dropped.
//! Appears as a thin gray line that highlights when hovered during drag.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::widget_base::WidgetBase;

/// Properties for the drop zone.
#[derive(Clone, PartialEq, Debug)]
pub struct DropZoneProps {
    /// Index where items will be inserted if dropped here.
    pub index: usize,
    /// Whether the drop zone is visible.
    pub visible: bool,
    /// Whether the drop zone is being hovered.
    pub hover: bool,
}

pub enum DropZoneOutput {}

/// Dumb widget: a thin box whose CSS classes reflect visible/hover state.
#[derive(Clone)]
pub struct DropZone {
    pub root: gtk::Widget,
    box_: gtk::Box,
    index: Rc<RefCell<usize>>,
    visible: Rc<RefCell<bool>>,
    hover: Rc<RefCell<bool>>,
}

impl DropZone {
    /// Create a new drop zone.
    pub fn new(props: &DropZoneProps) -> Self {
        let box_ = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        box_.set_hexpand(false);
        box_.set_vexpand(false);
        let root = box_.clone().upcast::<gtk::Widget>();

        let this = Self {
            root,
            box_,
            index: Rc::new(RefCell::new(props.index)),
            visible: Rc::new(RefCell::new(props.visible)),
            hover: Rc::new(RefCell::new(props.hover)),
        };
        this.apply_classes();
        this
    }

    fn apply_classes(&self) {
        // The reconciler replaces the full class list on every update.
        let mut classes = vec!["drop-zone"];
        if *self.visible.borrow() {
            classes.push("visible");
        }
        if *self.hover.borrow() {
            classes.push("hover");
        }
        self.box_.set_css_classes(&classes);
    }

    /// Get the insert index for this drop zone.
    pub fn index(&self) -> usize {
        *self.index.borrow()
    }

    /// Set the index for this drop zone.
    pub fn set_index(&mut self, index: usize) {
        *self.index.borrow_mut() = index;
    }

    /// Show or hide the drop zone.
    pub fn set_visible(&self, visible: bool) {
        *self.visible.borrow_mut() = visible;
        self.apply_classes();
    }

    /// Set hover state (highlighted when true).
    pub fn set_hover(&self, hover: bool) {
        *self.hover.borrow_mut() = hover;
        self.apply_classes();
    }
}

impl WidgetBase for DropZone {
    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }
}
