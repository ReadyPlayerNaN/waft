//! AppResultRowWidget -- dumb row for a single app search result.

use gtk::prelude::*;

use crate::icons::{Icon, IconWidget};

/// Whether the result is an application, compositor window, or command.
#[derive(Clone, PartialEq)]
pub enum ResultKind {
    App,
    Window,
    Command,
    /// Project container entry (launcher): opens the project's workspace
    /// and browser rather than a single app.
    Project,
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
/// (+ optional subtitle below it).
///
/// No Output enum -- selection and activation are handled at the list level.
/// Dumb widget: built once, updated in place from props.
///
/// Structure matches the vdom render exactly: without a subtitle the name
/// label is a direct child of the row (wrap-label width negotiation differs
/// inside an extra text column, observed as a ~2px glyph shift in the A/B
/// pixel diff); with a subtitle the name and subtitle live in a text column.
/// Updating across that boundary reparents the name label, mirroring the
/// keyed reconciler's restructure.
pub struct AppResultRowWidget {
    row: gtk::Box,
    icon: IconWidget,
    badge: gtk::Label,
    name: gtk::Label,
    subtitle: gtk::Label,
    text_column: gtk::Box,
}

impl AppResultRowWidget {
    fn badge_text(kind: &ResultKind) -> &'static str {
        match kind {
            ResultKind::App => "A",
            ResultKind::Window => "W",
            ResultKind::Command => ">",
            ResultKind::Project => "P",
        }
    }

    fn badge_classes(kind: &ResultKind) -> [&'static str; 2] {
        match kind {
            ResultKind::App => ["app-result-badge", "badge-app"],
            ResultKind::Window => ["app-result-badge", "badge-window"],
            ResultKind::Command => ["app-result-badge", "badge-command"],
            ResultKind::Project => ["app-result-badge", "badge-project"],
        }
    }

    /// Place the name label where the props demand: directly in the row when
    /// there is no subtitle, inside the text column when there is one.
    fn place_name(&self, with_subtitle: bool) {
        let in_column = self
            .name
            .parent()
            .map(|p| p.as_ptr() == self.text_column.clone().upcast::<gtk::Widget>().as_ptr())
            .unwrap_or(false);
        if with_subtitle == in_column {
            return;
        }
        if in_column {
            self.text_column.remove(&self.name);
            self.row
                .insert_child_after(&self.name, Some(self.icon.widget()));
        } else {
            self.row.remove(&self.name);
            self.text_column
                .insert_child_after(&self.name, None::<&gtk::Widget>);
        }
    }

    fn apply(&self, props: &AppResultRowProps) {
        let [badge_class, modifier] = Self::badge_classes(&props.kind);
        self.badge.set_css_classes(&[badge_class, modifier]);
        self.badge.set_text(Self::badge_text(&props.kind));
        self.icon.update_icon(&[Icon::Themed(props.icon.clone())]);
        match &props.highlight_markup {
            Some(m) => {
                self.name.set_use_markup(true);
                self.name.set_markup(m);
            }
            None => self.name.set_label(&props.name),
        }
        self.place_name(props.subtitle.is_some());
        self.subtitle
            .set_text(props.subtitle.as_deref().unwrap_or_default());
        self.subtitle.set_visible(props.subtitle.is_some());
    }

    pub fn build(props: &AppResultRowProps) -> Self {
        let [badge_class, modifier] = Self::badge_classes(&props.kind);
        let badge = gtk::Label::new(Some(Self::badge_text(&props.kind)));
        badge.set_css_classes(&[badge_class, modifier]);
        badge.set_hexpand(false);

        let icon = IconWidget::with_fallback(&[Icon::Themed(props.icon.clone())], 24, true);

        let name = gtk::Label::new(None);
        name.set_css_classes(&["app-result-name"]);
        name.set_xalign(0.0);
        name.set_wrap(true);
        name.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        name.set_hexpand(false);

        let subtitle = gtk::Label::new(None);
        subtitle.add_css_class("app-result-subtitle");
        subtitle.set_xalign(0.0);
        subtitle.set_hexpand(false);

        let text_column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text_column.set_hexpand(false);
        text_column.set_vexpand(false);
        text_column.append(&name);
        text_column.append(&subtitle);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("app-result-row");
        row.set_hexpand(false);
        row.set_vexpand(false);
        row.append(&badge);
        row.append(icon.widget());
        row.append(&text_column);

        let this = Self {
            row,
            icon,
            badge,
            name,
            subtitle,
            text_column,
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
