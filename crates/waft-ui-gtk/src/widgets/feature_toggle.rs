//! Declarative feature toggle widget.
//!
//! A unified toggle button that can be simple or expandable.
//! When expandable=false, only shows the main toggle button.
//! When expandable=true, shows both main button and expand button with menu support.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;

use crate::icons::{Icon, IconWidget};
use crate::widgets::menu_chevron::{MenuChevronProps, MenuChevronWidget};

/// Properties for rendering a feature toggle.
#[derive(Clone, PartialEq, Debug)]
pub struct FeatureToggleProps {
    pub active: bool,
    pub busy: bool,
    pub details: Option<String>,
    pub expandable: bool,
    pub icon: String,
    pub title: String,
    /// Optional deterministic menu ID. When provided, the toggle uses this
    /// instead of generating a random UUID. Callers should use
    /// `menu_id_for_widget(widget_id)` to produce a stable ID that
    /// matches any external content revealer.
    pub menu_id: Option<String>,
    /// Expanded state: tracks if the menu is open.
    pub expanded: bool,
}

/// Output events from the feature toggle.
#[derive(Debug, Clone)]
pub enum FeatureToggleOutput {
    Activate,
    Deactivate,
    ExpandToggle(bool),
}

fn details_label_classes() -> [&'static str; 3] {
    ["dim-label", "caption", "details"]
}

fn buttons_sensitive(props: &FeatureToggleProps) -> bool {
    !props.busy
}

fn has_details(props: &FeatureToggleProps) -> bool {
    props.details.is_some()
}

/// Dumb widget internals: built once, updated in place.
struct FeatureToggleInner {
    root: gtk::Box,
    main_button: gtk::Button,
    icon: IconWidget,
    title: gtk::Label,
    details_label: gtk::Label,
    details_revealer: gtk::Revealer,
    expand_button: gtk::Button,
    chevron: MenuChevronWidget,
    expand_revealer: gtk::Revealer,
}

impl FeatureToggleInner {
    fn root_classes(props: &FeatureToggleProps) -> Vec<&'static str> {
        let mut classes = vec!["feature-toggle"];
        if props.active {
            classes.push("active");
        }
        if props.busy {
            classes.push("busy");
        }
        if props.expandable {
            classes.push("expandable");
        }
        if props.expanded {
            classes.push("expanded");
        }
        if has_details(props) {
            classes.push("has-details");
        }
        classes
    }

    fn build(props: &FeatureToggleProps) -> Self {
        // Title label.
        let title = gtk::Label::new(Some(&props.title));
        title.set_css_classes(&["heading", "title"]);
        title.set_xalign(0.0);
        title.set_hexpand(false);

        // Details label inside a slide-down revealer; visibility tracks
        // `details` (the vdom version swapped an empty label in when absent).
        let details_label =
            gtk::Label::new(Some(props.details.as_deref().unwrap_or_default()));
        details_label.set_hexpand(false);
        details_label.set_css_classes(&details_label_classes());
        details_label.set_xalign(0.0);
        let details_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(200)
            .reveal_child(props.details.is_some())
            .build();
        details_revealer.set_vexpand(false);
        details_revealer.set_child(Some(&details_label));

        let text_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text_box.set_valign(gtk::Align::Center);
        text_box.set_hexpand(false);
        text_box.set_vexpand(false);
        text_box.append(&title);
        text_box.append(&details_revealer);

        // Main button content: icon + text column.
        let icon = IconWidget::with_fallback(&[Icon::Themed(props.icon.clone())], 24, true);
        let main_content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        main_content.set_valign(gtk::Align::Center);
        main_content.set_hexpand(false);
        main_content.set_vexpand(false);
        main_content.append(icon.widget());
        main_content.append(&text_box);

        // Main button: click emits Activate/Deactivate based on current state.
        let main_button = gtk::Button::new();
        main_button.add_css_class("toggle-main");
        main_button.set_hexpand(true);
        main_button.set_vexpand(false);
        main_button.set_sensitive(buttons_sensitive(props));
        main_button.set_child(Some(&main_content));

        // Expand button with chevron, wrapped in a slide-left revealer.
        let chevron = MenuChevronWidget::build(&MenuChevronProps {
            expanded: props.expanded,
        });
        let expand_button = gtk::Button::new();
        expand_button.add_css_class("toggle-expand");
        expand_button.set_hexpand(false);
        expand_button.set_vexpand(true);
        expand_button.set_sensitive(buttons_sensitive(props));
        expand_button.set_child(Some(&chevron.widget()));

        let expand_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideLeft)
            .transition_duration(200)
            .reveal_child(props.expandable)
            .build();
        expand_revealer.set_vexpand(true);
        expand_revealer.set_child(Some(&expand_button));

        // Root box: main button + expand revealer.
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.set_hexpand(true);
        root.set_vexpand(false);
        root.append(&main_button);
        root.append(&expand_revealer);

        let this = Self {
            root,
            main_button,
            icon,
            title,
            details_label,
            details_revealer,
            expand_button,
            chevron,
            expand_revealer,
        };
        this.apply(props);
        this
    }

    fn apply(&self, props: &FeatureToggleProps) {
        self.root.set_css_classes(&Self::root_classes(props));
        self.icon.update_icon(&[Icon::Themed(props.icon.clone())]);
        self.title.set_text(&props.title);
        self.details_label
            .set_text(props.details.as_deref().unwrap_or_default());
        self.details_revealer
            .set_reveal_child(props.details.is_some());
        self.chevron.update(&MenuChevronProps {
            expanded: props.expanded,
        });
        self.expand_revealer.set_reveal_child(props.expandable);
        self.main_button.set_sensitive(buttons_sensitive(props));
        self.expand_button.set_sensitive(buttons_sensitive(props));
    }
}

/// Wrapper around RenderComponent<FeatureToggleRender> with backward-compatible API.
#[derive(Clone)]
pub struct FeatureToggleWidget {
    inner: Rc<FeatureToggleInner>,
    props: Rc<RefCell<FeatureToggleProps>>,
    output: Callback<FeatureToggleOutput>,
    pub menu_id: Option<String>,
}

impl FeatureToggleWidget {
    /// Create a new feature toggle widget (backward-compatible factory).
    pub fn new(
        props: FeatureToggleProps,
        _menu_store: Option<std::rc::Rc<waft_core::menu_state::MenuStore>>,
    ) -> Self {
        let menu_id = props.menu_id.clone();
        let inner = Rc::new(FeatureToggleInner::build(&props));
        let props_cell = Rc::new(RefCell::new(props));

        let output: Callback<FeatureToggleOutput> = Rc::new(RefCell::new(None));
        inner.main_button.connect_clicked({
            let output = Rc::clone(&output);
            let props = Rc::clone(&props_cell);
            move |_| {
                let active = props.borrow().active;
                if let Some(ref cb) = *output.borrow() {
                    if active {
                        cb(FeatureToggleOutput::Deactivate);
                    } else {
                        cb(FeatureToggleOutput::Activate);
                    }
                }
            }
        });
        inner.expand_button.connect_clicked({
            let output = Rc::clone(&output);
            move |_| {
                if let Some(ref cb) = *output.borrow() {
                    cb(FeatureToggleOutput::ExpandToggle(true));
                }
            }
        });

        Self {
            inner,
            props: props_cell,
            output,
            menu_id,
        }
    }

    /// Set the callback for output events.
    pub fn connect_output<F>(&self, callback: F)
    where
        F: Fn(FeatureToggleOutput) + 'static,
    {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }

    /// Update the active state.
    pub fn set_active(&self, active: bool) {
        let mut props = self.props.borrow_mut();
        if props.active != active {
            props.active = active;
            self.inner.apply(&props);
        }
    }

    /// Update the busy state.
    pub fn set_busy(&self, busy: bool) {
        let mut props = self.props.borrow_mut();
        if props.busy != busy {
            props.busy = busy;
            self.inner.apply(&props);
        }
    }

    /// Update the expandable state.
    pub fn set_expandable(&self, expandable: bool) {
        let mut props = self.props.borrow_mut();
        if props.expandable != expandable {
            props.expandable = expandable;
            self.inner.apply(&props);
        }
    }

    /// Update the details text.
    pub fn set_details(&self, details: Option<String>) {
        let mut props = self.props.borrow_mut();
        if props.details != details {
            props.details = details;
            self.inner.apply(&props);
        }
    }

    /// Update the icon.
    pub fn set_icon(&self, icon: &str) {
        let mut props = self.props.borrow_mut();
        if props.icon != icon {
            props.icon = icon.to_string();
            self.inner.apply(&props);
        }
    }

    /// Update the title text.
    pub fn set_title(&self, title: &str) {
        let mut props = self.props.borrow_mut();
        if props.title != title {
            props.title = title.to_string();
            self.inner.apply(&props);
        }
    }

    /// Update the expanded state (called by parent when MenuStore changes).
    pub fn set_expanded(&self, expanded: bool) {
        let mut props = self.props.borrow_mut();
        if props.expanded != expanded {
            props.expanded = expanded;
            self.inner.apply(&props);
        }
    }

    /// Get a reference to the root widget.
    pub fn widget(&self) -> gtk::Widget {
        self.inner.root.clone().upcast()
    }
}

impl crate::widget_base::WidgetBase for FeatureToggleWidget {
    fn widget(&self) -> gtk::Widget {
        self.widget()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_label_classes_include_expected_selector() {
        assert_eq!(details_label_classes(), ["dim-label", "caption", "details"]);
    }

    #[test]
    fn busy_feature_toggle_disables_buttons() {
        let props = FeatureToggleProps {
            active: false,
            busy: true,
            details: None,
            expandable: false,
            icon: "test-icon".to_string(),
            title: "Test".to_string(),
            menu_id: None,
            expanded: false,
        };
        assert!(!buttons_sensitive(&props));
    }

    #[test]
    fn details_presence_marks_two_line_variant() {
        let props = FeatureToggleProps {
            active: false,
            busy: false,
            details: Some("Connected".to_string()),
            expandable: false,
            icon: "test-icon".to_string(),
            title: "Test".to_string(),
            menu_id: None,
            expanded: false,
        };
        assert!(has_details(&props));
    }
}
