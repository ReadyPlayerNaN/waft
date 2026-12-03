//! Reusable menu chevron widget.
//!
//! A chevron icon that gains the `expanded` CSS class when expanded,
//! suitable for menus and expandable content.

use gtk::prelude::*;

use crate::icons::{Icon, IconWidget};
use crate::vdom::Component;

/// Properties for the menu chevron.
#[derive(Clone, PartialEq, Debug)]
pub struct MenuChevronProps {
    pub expanded: bool,
}

/// Dumb widget: built once, updated in place, no output events.
pub struct MenuChevronWidget {
    icon: IconWidget,
}

impl MenuChevronWidget {
    pub fn build(props: &MenuChevronProps) -> Self {
        let icon = IconWidget::with_fallback(
            &[Icon::Themed("pan-down-symbolic".to_string())],
            16,
            true,
        );
        let this = Self { icon };
        this.apply(props);
        this
    }

    fn apply(&self, props: &MenuChevronProps) {
        // The reconciler replaces the full class list on every update.
        if props.expanded {
            self.icon
                .widget()
                .set_css_classes(&["menu-chevron", "expanded"]);
        } else {
            self.icon.widget().set_css_classes(&["menu-chevron"]);
        }
    }

    pub fn update(&self, props: &MenuChevronProps) {
        self.apply(props);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.icon.widget().clone().upcast()
    }
}

/// Retained until `feature_toggle.rs` (stage 4) stops composing this widget
/// through `VNode::new`.
impl Component for MenuChevronWidget {
    type Props = MenuChevronProps;
    type Output = ();

    fn build(props: &Self::Props) -> Self {
        MenuChevronWidget::build(props)
    }

    fn update(&self, props: &Self::Props) {
        MenuChevronWidget::update(self, props);
    }

    fn widget(&self) -> gtk::Widget {
        MenuChevronWidget::widget(self)
    }

    fn connect_output<F: Fn(()) + 'static>(&self, _callback: F) {}
}
