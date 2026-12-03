//! AppResultRowWidget -- dumb row for a single app search result.

use gtk::prelude::*;

use crate::icons::{Icon, IconWidget};
use crate::vdom::Component;

/// Whether the result is an application, compositor window, or command.
#[derive(Clone, PartialEq)]
pub enum ResultKind {
    App,
    Window,
    Command,
}

/// Properties for an app result row.
#[derive(Clone, PartialEq)]
pub struct AppResultRowProps {
    pub name: String,
    pub icon: String,
    pub kind: ResultKind,
    pub highlight_markup: Option<String>,
    pub subtitle: Option<String>,
}

/// Renders a horizontal row: badge + 24px icon + wrapping name label.
///
/// No Output enum -- selection and activation are handled at the list level.
/// Static dumb widget: built once from props, no updates.
pub struct AppResultRowWidget {
    row: gtk::Box,
}

impl AppResultRowWidget {
    pub fn build(props: &AppResultRowProps) -> Self {
        let (badge_text, badge_modifier) = match props.kind {
            ResultKind::App => ("A", "badge-app"),
            ResultKind::Window => ("W", "badge-window"),
            ResultKind::Command => (">", "badge-command"),
        };

        let badge = gtk::Label::new(Some(badge_text));
        badge.set_css_classes(&["app-result-badge", badge_modifier]);

        let icon = IconWidget::with_fallback(&[Icon::Themed(props.icon.clone())], 24, true);

        let name_label = gtk::Label::new(Some(&props.name));
        name_label.set_css_classes(&["app-result-name"]);
        name_label.set_xalign(0.0);
        name_label.set_wrap(true);
        name_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        match &props.highlight_markup {
            Some(m) => {
                name_label.set_use_markup(true);
                name_label.set_markup(m);
            }
            None => name_label.set_label(&props.name),
        }

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("app-result-row");
        row.append(&badge);
        row.append(icon.widget());
        match &props.subtitle {
            Some(sub) => {
                let subtitle_label = gtk::Label::new(Some(sub));
                subtitle_label.add_css_class("app-result-subtitle");
                subtitle_label.set_xalign(0.0);
                let text_column = gtk::Box::new(gtk::Orientation::Vertical, 0);
                text_column.append(&name_label);
                text_column.append(&subtitle_label);
                row.append(&text_column);
            }
            None => row.append(&name_label),
        }

        Self { row }
    }

    pub fn widget(&self) -> gtk::Widget {
        self.row.clone().upcast()
    }
}

/// Retained until `search_result_list.rs` (stage 4) stops composing this
/// widget through `VNode::new`.
impl Component for AppResultRowWidget {
    type Props = AppResultRowProps;
    type Output = ();

    fn build(props: &Self::Props) -> Self {
        AppResultRowWidget::build(props)
    }

    fn update(&self, _props: &Self::Props) {}

    fn widget(&self) -> gtk::Widget {
        AppResultRowWidget::widget(self)
    }

    fn connect_output<F: Fn(()) + 'static>(&self, _callback: F) {}
}
