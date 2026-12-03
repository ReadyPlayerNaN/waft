//! Slider widget — icon button, horizontal scale, and optional expand button.
//!
//! Dumb widget. The scale keeps the interaction model from the vdom
//! reconciler: user drags/wheel changes mark the scale as "interacting"
//! and debounce the commit callback, so programmatic value updates never
//! fight the pointer.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;

use crate::icons::{Icon, IconWidget};
use crate::vdom::Component;
use crate::widgets::menu_chevron::{MenuChevronProps, MenuChevronWidget};

/// Properties for rendering a slider.
#[derive(Clone, PartialEq, Debug)]
pub struct SliderRenderProps {
    pub icon: String,
    pub value: f64,
    pub disabled: bool,
    pub expandable: bool,
    pub expanded: bool,
}

/// Output events from the slider render.
#[derive(Debug, Clone)]
pub enum SliderRenderOutput {
    ValueChanged(f64),
    ValueCommit(f64),
    IconClick,
    ExpandClick,
}

/// Type of a scale callback receiving the value in 0.0..=1.0 units.
type ValueCallback = Rc<RefCell<Option<Box<dyn Fn(f64)>>>>;

/// Debounce delay after the last value change while the pointer is up
/// (keyboard, scroll wheel).
const COMMIT_DEBOUNCE_MS: u64 = 200;
/// Debounce delay after pointer release or gesture cancel.
const COMMIT_RELEASE_MS: u64 = 100;

/// The scale plus its interaction tracking (gesture, scroll, debounce).
/// Semantics replicated 1:1 from the vdom reconciler's scale entry.
struct InteractionScale {
    wrapper: gtk::Box,
    scale: gtk::Scale,
    value_changed_handler: gtk::glib::SignalHandlerId,
    interacting: Rc<RefCell<bool>>,
}

impl InteractionScale {
    fn build(value: f64, on_value_change: &ValueCallback, on_value_commit: &ValueCallback) -> Self {
        let adjustment = gtk::Adjustment::new(value * 100.0, 0.0, 100.0, 1.0, 10.0, 0.0);
        let scale = gtk::Scale::new(gtk::Orientation::Horizontal, Some(&adjustment));
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        scale.set_css_classes(&["slider-scale"]);

        let wrapper = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        wrapper.set_hexpand(true);
        wrapper.append(&scale);

        let interacting: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let pointer_down: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let debounce_source: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::new(RefCell::new(None));

        // Programmatic value changes fire value-changed too; while the user
        // is not holding the pointer down, treat them as interaction starts
        // and debounce the commit.
        let value_changed_handler = {
            let interacting = Rc::clone(&interacting);
            let pointer_down = Rc::clone(&pointer_down);
            let debounce_source = Rc::clone(&debounce_source);
            let scale_for_handler = scale.clone();
            let on_commit = Rc::clone(on_value_commit);
            let on_value_change = Rc::clone(on_value_change);
            scale.connect_value_changed(move |s| {
                let v = s.value() / 100.0;
                if !*pointer_down.borrow() {
                    *interacting.borrow_mut() = true;
                    schedule_interaction_end(
                        &debounce_source,
                        &interacting,
                        &scale_for_handler,
                        &on_commit,
                        COMMIT_DEBOUNCE_MS,
                    );
                }
                if let Some(ref callback) = *on_value_change.borrow() {
                    callback(v);
                }
            })
        };

        // GestureClick for press/release detection.
        let gesture_click = gtk::GestureClick::new();
        {
            let interacting = Rc::clone(&interacting);
            let pointer_down = Rc::clone(&pointer_down);
            let debounce_source = Rc::clone(&debounce_source);
            gesture_click.connect_pressed(move |_, _, _, _| {
                *pointer_down.borrow_mut() = true;
                *interacting.borrow_mut() = true;
                if let Some(source_id) = debounce_source.borrow_mut().take() {
                    source_id.remove();
                }
            });
        }
        {
            let interacting = Rc::clone(&interacting);
            let pointer_down = Rc::clone(&pointer_down);
            let debounce_source = Rc::clone(&debounce_source);
            let scale = scale.clone();
            let on_commit = Rc::clone(on_value_commit);
            gesture_click.connect_released(move |_, _, _, _| {
                *pointer_down.borrow_mut() = false;
                schedule_interaction_end(
                    &debounce_source,
                    &interacting,
                    &scale,
                    &on_commit,
                    COMMIT_RELEASE_MS,
                );
            });
        }
        {
            let interacting = Rc::clone(&interacting);
            let pointer_down = Rc::clone(&pointer_down);
            let debounce_source = Rc::clone(&debounce_source);
            let scale = scale.clone();
            let on_commit = Rc::clone(on_value_commit);
            gesture_click.connect_cancel(move |_, _| {
                *pointer_down.borrow_mut() = false;
                schedule_interaction_end(
                    &debounce_source,
                    &interacting,
                    &scale,
                    &on_commit,
                    COMMIT_RELEASE_MS,
                );
            });
        }
        scale.add_controller(gesture_click);

        // EventControllerScroll for mousewheel.
        let scroll_controller =
            gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        {
            let interacting = Rc::clone(&interacting);
            let debounce_source = Rc::clone(&debounce_source);
            let scale = scale.clone();
            let on_commit = Rc::clone(on_value_commit);
            scroll_controller.connect_scroll(move |_, _, _| {
                *interacting.borrow_mut() = true;
                schedule_interaction_end(
                    &debounce_source,
                    &interacting,
                    &scale,
                    &on_commit,
                    COMMIT_DEBOUNCE_MS,
                );
                gtk::glib::Propagation::Proceed
            });
        }
        scale.add_controller(scroll_controller);

        Self {
            wrapper,
            scale,
            value_changed_handler,
            interacting,
        }
    }

    fn apply(&self, value: f64) {
        // If the user is actively interacting, skip the programmatic update.
        if !*self.interacting.borrow() {
            self.scale.block_signal(&self.value_changed_handler);
            self.scale.set_value(value * 100.0);
            self.scale.unblock_signal(&self.value_changed_handler);
        }
    }
}

/// Cancel any pending debounce for a scale and schedule a new one-shot timer.
///
/// When the timer fires, `interacting` is set to `false` and the commit
/// callback is fired with the user's final value.
fn schedule_interaction_end(
    debounce_source: &Rc<RefCell<Option<gtk::glib::SourceId>>>,
    interacting: &Rc<RefCell<bool>>,
    scale: &gtk::Scale,
    on_value_commit: &ValueCallback,
    delay_ms: u64,
) {
    if let Some(source_id) = debounce_source.borrow_mut().take() {
        source_id.remove();
    }

    let interacting = Rc::clone(interacting);
    let scale = scale.clone();
    let debounce_source_inner = Rc::clone(debounce_source);
    let on_value_commit = Rc::clone(on_value_commit);

    let source_id = gtk::glib::timeout_add_local_once(
        std::time::Duration::from_millis(delay_ms),
        move || {
            *debounce_source_inner.borrow_mut() = None;
            let committed_value = scale.value() / 100.0;
            *interacting.borrow_mut() = false;
            if let Some(ref callback) = *on_value_commit.borrow() {
                callback(committed_value);
            }
        },
    );

    *debounce_source.borrow_mut() = Some(source_id);
}

/// Dumb widget: icon button, scale, and expand chevron in a revealer.
pub struct SliderWidget {
    root: gtk::Box,
    icon: IconWidget,
    scale: InteractionScale,
    chevron: MenuChevronWidget,
    revealer: gtk::Revealer,
    output: Callback<SliderRenderOutput>,
}

impl SliderWidget {
    fn apply_props(&self, props: &SliderRenderProps) {
        self.icon.update_icon(&[Icon::Themed(props.icon.clone())]);
        self.scale.apply(props.value);
        if props.disabled {
            self.root.set_css_classes(&["slider-row", "disabled"]);
        } else {
            self.root.set_css_classes(&["slider-row"]);
        }
        self.revealer.set_reveal_child(props.expandable);
        self.chevron.update(&MenuChevronProps {
            expanded: props.expanded,
        });
    }

    pub fn build(props: &SliderRenderProps) -> Self {
        let output: Callback<SliderRenderOutput> = Rc::new(RefCell::new(None));

        // Icon button.
        let icon = IconWidget::with_fallback(&[Icon::Themed(props.icon.clone())], 24, true);
        let icon_button = gtk::Button::new();
        icon_button.add_css_class("slider-icon");
        icon_button.set_child(Some(icon.widget()));
        {
            let output = Rc::clone(&output);
            icon_button.connect_clicked(move |_| {
                if let Some(ref cb) = *output.borrow() {
                    cb(SliderRenderOutput::IconClick);
                }
            });
        }

        // Scale with interaction tracking.
        let scale = InteractionScale::build(
            props.value,
            &{
                let output = Rc::clone(&output);
                Rc::new(RefCell::new(Some(Box::new(move |v| {
                    if let Some(ref cb) = *output.borrow() {
                        cb(SliderRenderOutput::ValueChanged(v));
                    }
                }))))
            },
            &{
                let output = Rc::clone(&output);
                Rc::new(RefCell::new(Some(Box::new(move |v| {
                    if let Some(ref cb) = *output.borrow() {
                        cb(SliderRenderOutput::ValueCommit(v));
                    }
                }))))
            },
        );

        // Expand button with chevron icon (inside a revealer).
        let chevron = MenuChevronWidget::build(&MenuChevronProps {
            expanded: props.expanded,
        });
        let expand_button = gtk::Button::new();
        expand_button.add_css_class("slider-expand");
        expand_button.set_child(Some(&chevron.widget()));
        {
            let output = Rc::clone(&output);
            expand_button.connect_clicked(move |_| {
                if let Some(ref cb) = *output.borrow() {
                    cb(SliderRenderOutput::ExpandClick);
                }
            });
        }

        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideLeft)
            .transition_duration(200)
            .reveal_child(props.expandable)
            .build();
        let revealer_child = gtk::Box::new(gtk::Orientation::Vertical, 0);
        revealer_child.append(&expand_button);
        revealer.set_child(Some(&revealer_child));

        // Controls box: icon + scale + expand.
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        controls.append(&icon_button);
        controls.append(&scale.wrapper);
        controls.append(&revealer);

        // Root box.
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_css_classes(&["slider-row"]);
        root.append(&controls);

        let this = Self {
            root,
            icon,
            scale,
            chevron,
            revealer,
            output,
        };
        this.apply_props(props);
        this
    }

    pub fn update(&self, props: &SliderRenderProps) {
        self.apply_props(props);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    pub fn connect_output<F: Fn(SliderRenderOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}

/// Retained until `slider_menu.rs` (stage 4) and `brightness_sliders.rs`
/// (stage 6) stop composing this widget through `VNode::with_output`.
impl Component for SliderWidget {
    type Props = SliderRenderProps;
    type Output = SliderRenderOutput;

    fn build(props: &Self::Props) -> Self {
        SliderWidget::build(props)
    }

    fn update(&self, props: &Self::Props) {
        SliderWidget::update(self, props);
    }

    fn widget(&self) -> gtk::Widget {
        SliderWidget::widget(self)
    }

    fn connect_output<F: Fn(Self::Output) + 'static>(&self, callback: F) {
        SliderWidget::connect_output(self, callback);
    }
}
