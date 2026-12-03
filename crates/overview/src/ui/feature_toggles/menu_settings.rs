use std::cell::RefCell;
use std::rc::Rc;

use waft_core::Callback;
use waft_ui_gtk::icons::Icon;

use super::menu_button::{
    FeatureToggleMenuButton, FeatureToggleMenuButtonOutput, FeatureToggleMenuButtonProps,
};

#[derive(Clone, PartialEq)]
pub struct FeatureToggleMenuSettingsButtonProps {
    pub label: String,
    pub visible: bool,
}

fn menu_button_props(props: &FeatureToggleMenuSettingsButtonProps) -> FeatureToggleMenuButtonProps {
    FeatureToggleMenuButtonProps {
        disabled: false,
        name: props.label.clone(),
        working: false,
        primary_icon: vec![Icon::parse("preferences-system-symbolic")],
        secondary_icon: vec![],
        visible: props.visible,
        switch_active: None,
    }
}

/// Settings button for the feature toggle menu. Dumb widget wrapping
/// [`FeatureToggleMenuButton`], forwarding its output.
pub struct FeatureToggleMenuSettingsButton {
    button: FeatureToggleMenuButton,
    output: Callback<FeatureToggleMenuButtonOutput>,
}

impl FeatureToggleMenuSettingsButton {
    pub fn build(props: &FeatureToggleMenuSettingsButtonProps) -> Self {
        let button = FeatureToggleMenuButton::build(&menu_button_props(props));
        let output: Callback<FeatureToggleMenuButtonOutput> = Rc::new(RefCell::new(None));
        button.connect_output({
            let output = Rc::clone(&output);
            move |out| {
                if let Some(ref cb) = *output.borrow() {
                    cb(out);
                }
            }
        });
        Self { button, output }
    }

    pub fn update(&self, props: &FeatureToggleMenuSettingsButtonProps) {
        self.button.update(&menu_button_props(props));
    }

    pub fn widget(&self) -> gtk::Widget {
        self.button.widget()
    }

    pub fn connect_output<F: Fn(FeatureToggleMenuButtonOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
