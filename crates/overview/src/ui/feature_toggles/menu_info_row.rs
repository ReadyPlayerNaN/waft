use gtk::prelude::*;

#[derive(Clone, PartialEq)]
pub struct FeatureToggleMenuInfoRowProps {
    pub label: String,
    pub value: String,
}

/// Per-row info display showing a label-value pair in the feature toggle menu.
/// Static dumb widget: built once from props, no updates, no output events.
/// (Consumers rebuild the menu instead of updating rows in place.)
pub struct FeatureToggleMenuInfoRow {
    row: gtk::Box,
}

impl FeatureToggleMenuInfoRow {
    pub fn build(props: &FeatureToggleMenuInfoRowProps) -> Self {
        let label = gtk::Label::new(Some(&props.label));
        label.add_css_class("dim-label");
        label.set_xalign(0.0);

        let value = gtk::Label::new(Some(&props.value));
        value.set_hexpand(true);
        value.set_xalign(1.0);

        let label_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        label_box.add_css_class("menu-row");
        label_box.append(&label);

        let value_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        value_box.add_css_class("menu-row");
        value_box.append(&value);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("menu-row");
        row.append(&label_box);
        row.append(&value_box);

        Self { row }
    }

    pub fn widget(&self) -> gtk::Widget {
        self.row.clone().upcast()
    }
}
