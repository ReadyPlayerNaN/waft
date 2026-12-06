//! Audio slider menu component.
//!
//! A vertical box containing a `SliderWidget` and a `Revealer` that holds a
//! device-selection list. The parent is responsible for managing expand state
//! and device data; this component is a pure function of its props.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use waft_core::Callback;
use waft_protocol::Urn;

use crate::audio::device_row::{AudioDeviceRow, AudioDeviceRowOutput, AudioDeviceRowProps};
use crate::widgets::slider::{SliderRenderOutput, SliderRenderProps, SliderWidget};

/// A single device entry in the menu list.
#[derive(Clone, PartialEq)]
pub struct AudioSliderDevice {
    pub urn: Urn,
    pub props: AudioDeviceRowProps,
}

/// Properties for the audio slider menu component.
#[derive(Clone, PartialEq)]
pub struct AudioSliderMenuProps {
    pub icon: String,
    pub value: f64,
    pub disabled: bool,
    pub expandable: bool,
    pub expanded: bool,
    pub devices: Vec<AudioSliderDevice>,
}

/// Output events from the audio slider menu.
pub enum AudioSliderMenuOutput {
    ValueChanged(f64),
    ValueCommit(f64),
    IconClick,
    ExpandClick,
    SelectDevice(Urn),
}

/// Dumb widget: built once, updated in place. Device rows are keyed by URN:
/// rows with the same URN update in place, absent rows are removed, new rows
/// are created, and container order follows the props order.
pub struct AudioSliderMenu {
    root: gtk::Box,
    slider: SliderWidget,
    revealer: gtk::Revealer,
    menu_box: gtk::Box,
    rows: RefCell<Vec<(Urn, AudioDeviceRow)>>,
    output: Callback<AudioSliderMenuOutput>,
}

impl AudioSliderMenu {
    fn apply(&self, props: &AudioSliderMenuProps) {
        self.slider.update(&SliderRenderProps {
            icon: props.icon.clone(),
            value: props.value,
            disabled: props.disabled,
            expandable: props.expandable,
            expanded: props.expanded,
        });
        self.revealer.set_reveal_child(props.expanded);

        let mut rows = self.rows.borrow_mut();
        // Remove absent devices.
        rows.retain(|(urn, row)| {
            if props.devices.iter().any(|d| d.urn == *urn) {
                true
            } else {
                self.menu_box.remove(&row.widget());
                false
            }
        });
        // Update existing and insert new rows in props order.
        for device in &props.devices {
            if let Some((_, row)) = rows.iter_mut().find(|(urn, _)| urn == &device.urn) {
                row.update(&device.props);
            } else {
                let row = AudioDeviceRow::build(&device.props);
                row.connect_output({
                    let urn = device.urn.clone();
                    let output = Rc::clone(&self.output);
                    move |_: AudioDeviceRowOutput| {
                        if let Some(ref cb) = *output.borrow() {
                            cb(AudioSliderMenuOutput::SelectDevice(urn.clone()));
                        }
                    }
                });
                self.menu_box.append(&row.widget());
                rows.push((device.urn.clone(), row));
            }
        }
        // Reorder container children to match props order. All rows are
        // already children of menu_box, so use reorder: insert_child_after
        // requires an unparented child and would assert on every apply.
        let mut previous: Option<gtk::Widget> = None;
        for device in &props.devices {
            let (_, row) = rows
                .iter()
                .find(|(urn, _)| urn == &device.urn)
                .expect("row exists after insert/update pass");
            let widget = row.widget();
            if previous.as_ref() != Some(&widget) {
                self.menu_box.reorder_child_after(&widget, previous.as_ref());
            }
            previous = Some(widget);
        }
    }

    pub fn build(props: &AudioSliderMenuProps) -> Self {
        let output: Callback<AudioSliderMenuOutput> = Rc::new(RefCell::new(None));

        let slider = SliderWidget::build(&SliderRenderProps {
            icon: props.icon.clone(),
            value: props.value,
            disabled: props.disabled,
            expandable: props.expandable,
            expanded: props.expanded,
        });
        slider.connect_output({
            let output = Rc::clone(&output);
            move |output_event| {
                if let Some(ref cb) = *output.borrow() {
                    cb(match output_event {
                        SliderRenderOutput::ValueChanged(v) => {
                            AudioSliderMenuOutput::ValueChanged(v)
                        }
                        SliderRenderOutput::ValueCommit(v) => AudioSliderMenuOutput::ValueCommit(v),
                        SliderRenderOutput::IconClick => AudioSliderMenuOutput::IconClick,
                        SliderRenderOutput::ExpandClick => AudioSliderMenuOutput::ExpandClick,
                    });
                }
            }
        });

        let menu_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        menu_box.add_css_class("menu-content");
        menu_box.set_hexpand(false);
        menu_box.set_vexpand(false);

        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(200)
            .reveal_child(props.expanded)
            .build();
        revealer.set_vexpand(false);
        revealer.set_child(Some(&menu_box));

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_hexpand(false);
        root.set_vexpand(false);
        root.append(&slider.widget());
        root.append(&revealer);

        let this = Self {
            root,
            slider,
            revealer,
            menu_box,
            rows: RefCell::new(Vec::new()),
            output,
        };
        this.apply(props);
        this
    }

    pub fn update(&self, props: &AudioSliderMenuProps) {
        self.apply(props);
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    pub fn connect_output<F: Fn(AudioSliderMenuOutput) + 'static>(&self, callback: F) {
        *self.output.borrow_mut() = Some(Box::new(callback));
    }
}
