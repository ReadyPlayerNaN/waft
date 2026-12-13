//! Collapsible description body with an optional attached preview image.
//!
//! Shows a truncated label (3 lines, ellipsized) with a "show more" toggle
//! that reveals the full text and the image. Emits [`ExpandableDescriptionOutput::RevealSettled`]
//! after each reveal transition so owners can relayout (e.g. layer-shell
//! window resizing).

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::links::connect_label_link_handler;

/// Type alias for output callback to reduce complexity.
type OutputCallback<T> = Rc<RefCell<Option<Box<dyn Fn(T)>>>>;

/// Localized labels for the expand/collapse toggle.
#[derive(Clone, Copy)]
pub struct ExpandLabels<'a> {
    pub show_more: &'a str,
    pub show_less: &'a str,
}

/// Construction props for [`ExpandableDescriptionWidget`].
#[derive(Clone, Copy)]
pub struct ExpandableDescriptionProps<'a> {
    /// Prepared markup for the description text.
    pub text_markup: &'a str,
    /// Optional preview image file path, shown in the expanded view.
    pub image: Option<&'a str>,
    pub expand_labels: ExpandLabels<'a>,
}

/// Output events from an expandable description.
#[derive(Debug, Clone, Copy)]
pub enum ExpandableDescriptionOutput {
    /// The expand/collapse reveal transition settled.
    RevealSettled,
}

/// A dumb widget: truncated text + expand toggle + revealed body with image.
pub struct ExpandableDescriptionWidget {
    root: gtk::Box,
    description_label: gtk::Label,
    expanded_label: gtk::Label,
    expand_revealer: gtk::Revealer,
    expand_button: gtk::Button,
    expand_more_label: Rc<RefCell<String>>,
    image_slot: gtk::Box,
    preview: Rc<RefCell<Option<gtk::Picture>>>,
    on_output: OutputCallback<ExpandableDescriptionOutput>,
}

impl ExpandableDescriptionWidget {
    pub fn new(props: ExpandableDescriptionProps<'_>) -> Self {
        let ExpandableDescriptionProps {
            text_markup,
            image,
            expand_labels,
        } = props;

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .build();

        // Collapsed description (truncated to 3 lines)
        let description_label = gtk::Label::builder()
            .css_classes(["dim-label"])
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .use_markup(true)
            .lines(3)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        description_label.set_markup(text_markup);
        connect_label_link_handler(&description_label);

        // Expanded body: full text plus optional preview image
        let expanded_label = gtk::Label::builder()
            .css_classes(["dim-label"])
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .use_markup(true)
            .build();
        expanded_label.set_markup(text_markup);
        connect_label_link_handler(&expanded_label);

        let image_slot = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();
        image_slot.append(&expanded_label);

        let preview = Rc::new(RefCell::new(None::<gtk::Picture>));

        let expand_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(200)
            .reveal_child(false)
            .build();
        expand_revealer.set_child(Some(&image_slot));

        let expand_button = gtk::Button::builder()
            .label(expand_labels.show_more)
            .css_classes(["flat", "notification-expand-btn"])
            .halign(gtk::Align::Start)
            .visible(false)
            .build();

        let on_output: OutputCallback<ExpandableDescriptionOutput> = Rc::new(RefCell::new(None));

        // Toggle expand/collapse on button click
        {
            let desc_label = description_label.clone();
            let exp_revealer = expand_revealer.clone();
            let btn = expand_button.clone();
            let preview_ref = preview.clone();
            let labels = (expand_labels.show_more.to_string(), expand_labels.show_less.to_string());
            expand_button.connect_clicked(move |_| {
                let revealing = !exp_revealer.reveals_child();
                exp_revealer.set_reveal_child(revealing);
                desc_label.set_visible(!revealing);
                btn.set_label(if revealing { &labels.1 } else { &labels.0 });
                if let Some(ref picture) = *preview_ref.borrow() {
                    picture.set_visible(revealing);
                }
            });
        }

        root.append(&description_label);
        root.append(&expand_revealer);
        root.append(&expand_button);

        // Check if description is ellipsized and show expand button. The
        // idle check after construction can run before the label has an
        // allocation (fresh card, not yet mapped), so re-check on map too.
        {
            let btn = expand_button.clone();
            let label = description_label.clone();
            let check = move || {
                let btn = btn.clone();
                let label = label.clone();
                gtk::glib::idle_add_local_once(move || {
                    btn.set_visible(label.layout().is_ellipsized());
                });
            };
            check();
            description_label.connect_map(move |_| check());
        }

        let widget = Self {
            root,
            description_label,
            expanded_label,
            expand_revealer,
            expand_button,
            expand_more_label: Rc::new(RefCell::new(expand_labels.show_more.to_string())),
            image_slot,
            preview,
            on_output,
        };
        widget.set_image(image);
        widget
    }

    /// Set the callback for output events.
    pub fn connect_output<F>(&self, callback: F)
    where
        F: Fn(ExpandableDescriptionOutput) + 'static,
    {
        *self.on_output.borrow_mut() = Some(Box::new(callback));
    }

    /// Wire the reveal-settled notification to an external callback
    /// (typically the layer-shell window resize trigger).
    pub fn connect_reveal_settled<F>(&self, callback: F)
    where
        F: Fn() + 'static,
    {
        self.expand_revealer.connect_child_revealed_notify(move |_| {
            callback();
        });
    }

    pub fn root(&self) -> &gtk::Box {
        &self.root
    }

    /// Replace the description text. Re-evaluates truncation and collapses
    /// the body when the new text no longer needs expanding.
    pub fn set_text_markup(&self, text_markup: &str) {
        self.description_label.set_markup(text_markup);
        self.expanded_label.set_markup(text_markup);

        // If expanded and new text no longer needs truncation, collapse
        let expand_revealer = self.expand_revealer.clone();
        let expand_button = self.expand_button.clone();
        let description_label = self.description_label.clone();
        let expand_more_label = self.expand_more_label.clone();
        gtk::glib::idle_add_local_once(move || {
            let is_ellipsized = description_label.layout().is_ellipsized();
            if !is_ellipsized && expand_revealer.reveals_child() {
                expand_revealer.set_reveal_child(false);
                description_label.set_visible(true);
                expand_button.set_label(&expand_more_label.borrow());
            }
            expand_button.set_visible(is_ellipsized);
        });
    }

    /// Programmatic expand/collapse toggle (tests and probes).
    #[doc(hidden)]
    pub fn toggle_expanded(&self) {
        let revealing = !self.expand_revealer.reveals_child();
        self.expand_revealer.set_reveal_child(revealing);
        self.description_label.set_visible(!revealing);
        let labels = self.expand_more_label.borrow().clone();
        let _ = labels;
        if let Some(ref picture) = *self.preview.borrow() {
            picture.set_visible(revealing);
        }
    }

    #[doc(hidden)]
    pub fn debug_state(&self) -> String {
        format!(
            "reveals={} desc_visible={} expanded_visible={} picture_visible={} child={}",
            self.expand_revealer.reveals_child(),
            self.description_label.is_visible(),
            self.expanded_label.is_visible(),
            self.preview.borrow().as_ref().map(gtk::prelude::WidgetExt::is_visible).unwrap_or_default(),
            self.expand_revealer.child().map(|c| c.is_visible()).unwrap_or_default(),
        )
    }

    /// Replace the attached preview image. Keeps the expanded label in place.
    pub fn set_image(&self, image: Option<&str>) {
        if let Some(ref old) = *self.preview.borrow() {
            self.image_slot.remove(old);
        }
        *self.preview.borrow_mut() = None;
        if let Some(path) = image {
            let picture = gtk::Picture::for_filename(path);
            picture.set_height_request(200);
            picture.set_can_shrink(true);
            picture.set_halign(gtk::Align::Fill);
            picture.set_visible(self.expand_revealer.reveals_child());
            self.image_slot.append(&picture);
            *self.preview.borrow_mut() = Some(picture);
        }
    }
}
