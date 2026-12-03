use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_ui_gtk::icons::{Icon, IconWidget};
use waft_core::Callback;
use waft_ui_gtk::vdom::Component;

#[derive(Clone, PartialEq)]
pub struct FeatureToggleMenuButtonProps {
    pub disabled: bool,
    pub name: String,
    pub working: bool,
    pub primary_icon: Vec<Icon>,
    pub secondary_icon: Vec<Icon>,
    pub visible: bool,
    /// When `Some`, renders a non-interactive display-only switch in the right slot.
    pub switch_active: Option<bool>,
}

pub enum FeatureToggleMenuButtonOutput {
    Click,
}

/// Menu row button for feature toggles. Dumb widget: built once, updated in
/// place from props, events flow up through [`connect_output`](Self::connect_output).
pub struct FeatureToggleMenuButton {
    button: gtk::Button,
    primary_icons: IconWidget,
    secondary_icons: IconWidget,
    name_label: gtk::Label,
    spinner: gtk::Spinner,
    display_switch: gtk::Switch,
    output: Callback<FeatureToggleMenuButtonOutput>,
}

impl FeatureToggleMenuButton {
    fn apply_icons(widget: &IconWidget, icons: &[Icon]) {
        widget.update_icon(icons);
        widget.widget().set_visible(!icons.is_empty());
    }

    fn apply_props(&self, props: &FeatureToggleMenuButtonProps) {
        Self::apply_icons(&self.primary_icons, &props.primary_icon);
        Self::apply_icons(&self.secondary_icons, &props.secondary_icon);
        self.name_label.set_text(&props.name);
        self.spinner.set_spinning(props.working);
        self.spinner.set_visible(props.working);
        self.display_switch
            .set_visible(props.switch_active.is_some());
        if let Some(active) = props.switch_active {
            self.display_switch.set_active(active);
        }
        self.button
            .set_sensitive(!props.disabled && !props.working);
        self.button.set_visible(props.visible);
    }
}

impl Component for FeatureToggleMenuButton {
    type Props = FeatureToggleMenuButtonProps;
    type Output = FeatureToggleMenuButtonOutput;

    fn build(props: &Self::Props) -> Self {
        let output: Callback<Self::Output> = Rc::new(RefCell::new(None));

        let primary_icons = IconWidget::with_fallback(&props.primary_icon, 16, true);
        primary_icons
            .widget()
            .set_visible(!props.primary_icon.is_empty());
        let secondary_icons = IconWidget::with_fallback(&props.secondary_icon, 16, true);
        secondary_icons
            .widget()
            .set_visible(!props.secondary_icon.is_empty());

        let icon_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        icon_box.set_valign(gtk::Align::Center);
        icon_box.append(primary_icons.widget());
        icon_box.append(secondary_icons.widget());

        let name_label = gtk::Label::new(Some(&props.name));
        name_label.set_hexpand(true);
        name_label.set_xalign(0.0);
        name_label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let spinner = gtk::Spinner::new();
        spinner.set_spinning(props.working);
        spinner.set_visible(props.working);

        let display_switch = gtk::Switch::new();
        display_switch.set_sensitive(false);
        display_switch.add_css_class("device-switch");
        display_switch.set_visible(props.switch_active.is_some());
        if let Some(active) = props.switch_active {
            display_switch.set_active(active);
        }
        let right_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        right_box.set_valign(gtk::Align::Center);
        right_box.append(&display_switch);

        let button = gtk::Button::new();
        button.add_css_class("flat");
        button.add_css_class("device-row");

        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inner.append(&icon_box);
        inner.append(&name_label);
        inner.append(&spinner);
        inner.append(&right_box);
        button.set_child(Some(&inner));

        let output_for_click = Rc::clone(&output);
        button.connect_clicked(move |_| {
            if let Some(ref cb) = *output_for_click.borrow() {
                cb(FeatureToggleMenuButtonOutput::Click);
            }
        });

        let this = Self {
            button,
            primary_icons,
            secondary_icons,
            name_label,
            spinner,
            display_switch,
            output,
        };
        this.apply_props(props);
        this
    }

    fn update(&self, props: &Self::Props) {
        self.apply_props(props);
    }

    fn widget(&self) -> gtk::Widget {
        self.button.clone().upcast()
    }

    fn connect_output<F: Fn(Self::Output) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
