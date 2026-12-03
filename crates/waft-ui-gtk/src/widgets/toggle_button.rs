//! ToggleButton widget - declarative icon toggle button with active state

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::icons::{Icon, IconWidget};
use crate::widget_base::WidgetBase;

/// Properties for the toggle button.
#[derive(Clone, PartialEq, Debug)]
pub struct ToggleButtonProps {
    pub icon: String,
    pub active: bool,
}

pub enum ToggleButtonOutput {}

/// Dumb widget: built once, updated in place, no output events.
pub struct ToggleButtonWidget {
    button: gtk::ToggleButton,
    icon: IconWidget,
    props: Rc<RefCell<ToggleButtonProps>>,
}

impl ToggleButtonWidget {
    /// Create a new toggle button widget.
    pub fn new(props: ToggleButtonProps) -> Self {
        let button = gtk::ToggleButton::new();
        button.set_active(props.active);
        button.set_css_classes(&["toggle-button"]);

        let icon = IconWidget::with_fallback(&[Icon::Themed(props.icon.clone())], 24, true);
        button.set_child(Some(icon.widget()));

        Self {
            button,
            icon,
            props: Rc::new(RefCell::new(props)),
        }
    }

    /// Set the active state.
    pub fn set_active(&self, active: bool) {
        self.props.borrow_mut().active = active;
        self.button.set_active(active);
    }

    /// Set the icon.
    pub fn set_icon(&self, icon: &str) {
        self.props.borrow_mut().icon = icon.to_string();
        self.icon
            .update_icon(&[Icon::Themed(icon.to_string())]);
    }

    /// Get a reference to the root widget.
    pub fn widget(&self) -> gtk::Widget {
        self.button.clone().upcast()
    }
}

impl WidgetBase for ToggleButtonWidget {
    fn widget(&self) -> gtk::Widget {
        ToggleButtonWidget::widget(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_init::init_gtk_for_tests;

    #[test]
    #[ignore = "Requires GTK main thread - run with --test-threads=1"]
    fn test_toggle_button_widget_set_active() {
        init_gtk_for_tests();

        let toggle_button = ToggleButtonWidget::new(ToggleButtonProps {
            icon: "starred-symbolic".to_string(),
            active: false,
        });

        // Verify widget is created
        let _ = toggle_button.widget();
        toggle_button.set_active(true);
        toggle_button.set_active(false);
    }

    #[test]
    #[ignore = "Requires GTK main thread - run with --test-threads=1"]
    fn test_toggle_button_widget_set_icon() {
        init_gtk_for_tests();

        let toggle_button = ToggleButtonWidget::new(ToggleButtonProps {
            icon: "starred-symbolic".to_string(),
            active: false,
        });

        toggle_button.set_icon("emblem-favorite-symbolic");
        // Icon change is internal - just verify no crash
    }
}
