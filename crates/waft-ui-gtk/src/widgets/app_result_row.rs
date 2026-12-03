//! AppResultRowWidget -- dumb row for a single app search result.

use gtk::prelude::*;

use crate::icons::{Icon, IconWidget};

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

/// Renders a horizontal row: badge + 24px icon + wrapping name label
/// (+ optional subtitle).
///
/// No Output enum -- selection and activation are handled at the list level.
/// Dumb widget: built once, updated in place from props.
///
/// Structure note: the name and subtitle labels always live in a vertical
/// text column; the subtitle's visibility tracks `props.subtitle`. The vdom
/// version built two different trees depending on subtitle presence; the
/// rendered layout is identical and this form can update in place.
pub struct AppResultRowWidget {
    row: gtk::Box,
    badge: gtk::Label,
    icon: IconWidget,
    name: gtk::Label,
    subtitle: gtk::Label,
}

impl AppResultRowWidget {
    fn badge_classes(kind: &ResultKind) -> [&'static str; 2] {
        match kind {
            ResultKind::App => ["app-result-badge", "badge-app"],
            ResultKind::Window => ["app-result-badge", "badge-window"],
            ResultKind::Command => ["app-result-badge", "badge-command"],
        }
    }

    fn apply(&self, props: &AppResultRowProps) {
        let [badge, modifier] = Self::badge_classes(&props.kind);
        self.badge.set_css_classes(&[badge, modifier]);
        self.icon.update_icon(&[Icon::Themed(props.icon.clone())]);
        match &props.highlight_markup {
            Some(m) => {
                self.name.set_use_markup(true);
                self.name.set_markup(m);
            }
            None => self.name.set_label(&props.name),
        }
        self.subtitle
            .set_text(props.subtitle.as_deref().unwrap_or_default());
        self.subtitle.set_visible(props.subtitle.is_some());
    }

    pub fn build(props: &AppResultRowProps) -> Self {
        let [badge_class, modifier] = Self::badge_classes(&props.kind);
        let badge = gtk::Label::new(None);
        badge.set_css_classes(&[badge_class, modifier]);

        let icon = IconWidget::with_fallback(&[Icon::Themed(props.icon.clone())], 24, true);

        let name = gtk::Label::new(None);
        name.set_css_classes(&["app-result-name"]);
        name.set_xalign(0.0);
        name.set_wrap(true);
        name.set_wrap_mode(gtk::pango::WrapMode::WordChar);

        let subtitle = gtk::Label::new(None);
        subtitle.add_css_class("app-result-subtitle");
        subtitle.set_xalign(0.0);

        let text_column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text_column.append(&name);
        text_column.append(&subtitle);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("app-result-row");
        row.append(&badge);
        row.append(icon.widget());
        row.append(&text_column);

        let this = Self {
            row,
            badge,
            icon,
            name,
            subtitle,
        };
        this.apply(props);
        this
    }

    pub fn update(&self, props: &AppResultRowProps) {
        self.apply(props);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.row.clone().upcast()
    }
}
