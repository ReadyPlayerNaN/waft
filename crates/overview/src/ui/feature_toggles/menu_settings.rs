use std::cell::RefCell;
use std::rc::Rc;

use waft_ui_gtk::icons::Icon;
use waft_core::Callback;
use waft_ui_gtk::vdom::Component;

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

impl Component for FeatureToggleMenuSettingsButton {
    type Props = FeatureToggleMenuSettingsButtonProps;
    type Output = FeatureToggleMenuButtonOutput;

    fn build(props: &Self::Props) -> Self {
        let button = FeatureToggleMenuButton::build(&menu_button_props(props));
        let output: Callback<Self::Output> = Rc::new(RefCell::new(None));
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

    fn update(&self, props: &Self::Props) {
        self.button.update(&menu_button_props(props));
    }

    fn widget(&self) -> gtk::Widget {
        self.button.widget()
    }

    fn connect_output<F: Fn(Self::Output) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
