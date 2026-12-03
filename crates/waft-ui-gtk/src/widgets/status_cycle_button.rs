//! StatusCycleButton widget — displays current option and cycles to next on click.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;

use crate::icons::{Icon, IconWidget};
use crate::widget_base::WidgetBase;

/// An option for StatusCycleButton.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusOption {
    pub id: String,
    pub label: String,
}

/// Properties for the status cycle button.
#[derive(Clone, PartialEq, Debug)]
pub struct StatusCycleButtonProps {
    pub value: String,
    pub icon: String,
    pub options: Vec<StatusOption>,
}

pub enum StatusCycleButtonOutput {
    Cycle(String), // Emits next option ID
}

/// Dumb widget internals: built once, updated in place.
struct StatusCycleButtonInner {
    button: gtk::Button,
    icon: IconWidget,
    label: gtk::Label,
}

impl StatusCycleButtonInner {
    fn build(props: &StatusCycleButtonProps) -> Self {
        let icon = IconWidget::with_fallback(&[Icon::parse(&props.icon)], 16, true);
        let label = gtk::Label::new(Some(&Self::find_label(&props.value, &props.options)));
        label.set_hexpand(false);

        let box_content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        box_content.set_hexpand(false);
        box_content.set_vexpand(false);
        box_content.append(icon.widget());
        box_content.append(&label);

        let button = gtk::Button::new();
        button.set_css_classes(&["flat", "status-cycle-button"]);
        button.set_hexpand(false);
        button.set_vexpand(false);
        button.set_sensitive(props.options.len() >= 2);
        button.set_child(Some(&box_content));

        Self {
            button,
            icon,
            label,
        }
    }

    fn apply(&self, props: &StatusCycleButtonProps) {
        self.icon.update_icon(&[Icon::parse(&props.icon)]);
        self.label
            .set_text(&Self::find_label(&props.value, &props.options));
        self.button.set_sensitive(props.options.len() >= 2);
    }

    /// Find the label for the given value, or "---" if not found.
    fn find_label(value: &str, options: &[StatusOption]) -> String {
        options
            .iter()
            .find(|o| o.id == value)
            .map(|o| o.label.clone())
            .unwrap_or_else(|| "---".to_string())
    }

    /// Get the next option ID after the current value.
    /// If value not found in options, returns the first option's ID.
    fn next_option_id(value: &str, options: &[StatusOption]) -> String {
        if options.is_empty() {
            return String::new();
        }
        let current_idx = options.iter().position(|o| o.id == value);
        match current_idx {
            Some(idx) => {
                let next_idx = (idx + 1) % options.len();
                options[next_idx].id.clone()
            }
            None => options[0].id.clone(),
        }
    }
}

/// Wrapper providing the stateful interface over [`StatusCycleButtonInner`].
#[derive(Clone)]
pub struct StatusCycleButtonWidget {
    inner: Rc<StatusCycleButtonInner>,
    props: Rc<RefCell<StatusCycleButtonProps>>,
    output: Callback<StatusCycleButtonOutput>,
}

impl StatusCycleButtonWidget {
    /// Create a new status cycle button widget.
    pub fn new(value: &str, icon: &str, options: &[StatusOption]) -> Self {
        let props = StatusCycleButtonProps {
            value: value.to_string(),
            icon: icon.to_string(),
            options: options.to_vec(),
        };
        let props_cell = Rc::new(RefCell::new(props.clone()));
        let inner = Rc::new(StatusCycleButtonInner::build(&props));

        let output: Callback<StatusCycleButtonOutput> = Rc::new(RefCell::new(None));
        let output_for_click = Rc::clone(&output);
        let props_for_click = Rc::clone(&props_cell);
        inner.button.connect_clicked(move |_| {
            let (value, options) = {
                let props = props_for_click.borrow();
                (props.value.clone(), props.options.clone())
            };
            let next_id = StatusCycleButtonInner::next_option_id(&value, &options);
            if let Some(ref cb) = *output_for_click.borrow() {
                cb(StatusCycleButtonOutput::Cycle(next_id));
            }
        });

        Self {
            inner,
            props: props_cell,
            output,
        }
    }

    /// Connect an output callback to the widget.
    pub fn connect_output<F: Fn(StatusCycleButtonOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }

    /// Update value.
    pub fn set_value(&self, value: &str) {
        let mut props = self.props.borrow_mut();
        props.value = value.to_string();
        self.inner.apply(&props);
    }

    /// Update the icon.
    pub fn set_icon(&self, icon: &str) {
        let mut props = self.props.borrow_mut();
        props.icon = icon.to_string();
        self.inner.apply(&props);
    }

    /// Update options.
    pub fn set_options(&self, options: &[StatusOption]) {
        let mut props = self.props.borrow_mut();
        props.options = options.to_vec();
        self.inner.apply(&props);
    }

    /// Get a reference to the root widget.
    pub fn widget(&self) -> gtk::Widget {
        self.inner.button.clone().upcast()
    }
}

impl WidgetBase for StatusCycleButtonWidget {
    fn widget(&self) -> gtk::Widget {
        self.widget()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_find_label_found() {
        let options = vec![
            StatusOption {
                id: "a".to_string(),
                label: "Label A".to_string(),
            },
            StatusOption {
                id: "b".to_string(),
                label: "Label B".to_string(),
            },
        ];
        assert_eq!(
            StatusCycleButtonInner::find_label("a", &options),
            "Label A"
        );
        assert_eq!(
            StatusCycleButtonInner::find_label("b", &options),
            "Label B"
        );
    }

    #[test]
    fn test_find_label_not_found() {
        let options = vec![StatusOption {
            id: "a".to_string(),
            label: "Label A".to_string(),
        }];
        assert_eq!(StatusCycleButtonInner::find_label("x", &options), "---");
    }

    #[test]
    fn test_find_label_empty() {
        let options: Vec<StatusOption> = vec![];
        assert_eq!(StatusCycleButtonInner::find_label("a", &options), "---");
    }

    #[test]
    fn test_next_option_id_cycle() {
        let options = vec![
            StatusOption {
                id: "a".to_string(),
                label: "A".to_string(),
            },
            StatusOption {
                id: "b".to_string(),
                label: "B".to_string(),
            },
            StatusOption {
                id: "c".to_string(),
                label: "C".to_string(),
            },
        ];

        assert_eq!(StatusCycleButtonInner::next_option_id("a", &options), "b");
        assert_eq!(StatusCycleButtonInner::next_option_id("b", &options), "c");
        assert_eq!(StatusCycleButtonInner::next_option_id("c", &options), "a");
    }

    #[test]
    fn test_next_option_id_not_found() {
        let options = vec![
            StatusOption {
                id: "a".to_string(),
                label: "A".to_string(),
            },
            StatusOption {
                id: "b".to_string(),
                label: "B".to_string(),
            },
        ];

        // If not found, returns the first option
        assert_eq!(StatusCycleButtonInner::next_option_id("x", &options), "a");
    }

    #[test]
    fn test_next_option_id_empty() {
        let options: Vec<StatusOption> = vec![];
        assert_eq!(StatusCycleButtonInner::next_option_id("a", &options), "");
    }

    #[test]
    fn test_next_option_id_single() {
        let options = vec![StatusOption {
            id: "a".to_string(),
            label: "A".to_string(),
        }];

        // Cycling with single option returns itself
        assert_eq!(StatusCycleButtonInner::next_option_id("a", &options), "a");
    }
}
