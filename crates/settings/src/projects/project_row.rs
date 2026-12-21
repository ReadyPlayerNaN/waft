//! XML-backed row for a project container entry.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::i18n::t;

/// Input data for constructing or updating a project row.
#[derive(Clone, PartialEq)]
pub struct ProjectRowProps {
    pub name: String,
    /// One-line summary (browser + workspace).
    pub summary: String,
}

/// Output events from a project row.
#[derive(Debug, Clone)]
pub enum ProjectRowOutput {
    Open(gtk::Button),
    Edit,
    Delete,
}

type OutputCallback = Rc<RefCell<Option<Box<dyn Fn(ProjectRowOutput)>>>>;

/// Project row with XML-defined structure and Rust-owned callbacks.
pub struct ProjectRow {
    pub root: adw::ActionRow,
    output_cb: OutputCallback,
}

impl ProjectRow {
    pub fn build(props: &ProjectRowProps) -> Self {
        let builder = gtk::Builder::from_resource("/com/waft/settings/project-row.ui");
        let root: adw::ActionRow = builder
            .object("root")
            .expect("project-row.ui must contain root");
        let open_button: gtk::Button = builder
            .object("open_button")
            .expect("project-row.ui must contain open_button");
        open_button.set_label(&t("projects-open"));
        let edit_button: gtk::Button = builder
            .object("edit_button")
            .expect("project-row.ui must contain edit_button");
        let delete_button: gtk::Button = builder
            .object("delete_button")
            .expect("project-row.ui must contain delete_button");
        edit_button.set_label(&t("projects-edit"));
        delete_button.set_label(&t("projects-delete"));

        root.set_title(&props.name);
        root.set_subtitle(&props.summary);

        let output_cb: OutputCallback = Rc::new(RefCell::new(None));
        {
            let output_cb = output_cb.clone();
            open_button.connect_clicked(move |button| {
                if let Some(callback) = output_cb.borrow().as_ref() {
                    callback(ProjectRowOutput::Open(button.clone()));
                }
            });
        }
        {
            let output_cb = output_cb.clone();
            edit_button.connect_clicked(move |_| {
                if let Some(callback) = output_cb.borrow().as_ref() {
                    callback(ProjectRowOutput::Edit);
                }
            });
        }
        {
            let output_cb = output_cb.clone();
            delete_button.connect_clicked(move |_| {
                if let Some(callback) = output_cb.borrow().as_ref() {
                    callback(ProjectRowOutput::Delete);
                }
            });
        }

        Self {
            root,
            output_cb,
        }
    }

    pub fn connect_output(&self, cb: impl Fn(ProjectRowOutput) + 'static) {
        *self.output_cb.borrow_mut() = Some(Box::new(cb));
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
}
