//! Small, explicit helpers for keyed GTK child lists.
//!
//! Page controllers own the key-to-widget maps and decide when to create,
//! update, or remove entries. This module centralizes the ordering operation
//! so a `HashMap` never determines visible row order.

use gtk::prelude::*;

/// Reorder existing children without recreating them.
///
/// Each widget is reordered inside its ACTUAL parent, not necessarily the
/// `parent` the caller passes: rows added to an `AdwPreferencesGroup` are
/// children of the group's internal `GtkListBox`, so inserting them against
/// the group would assert (`previous_sibling` parent mismatch) and visually
/// pull the rows out of the boxed list. The caller's `parent` is only the
/// fallback for widgets that have no parent yet. A widget whose predecessor
/// lives in a different container starts its own ordering chain (the sibling
/// link is only valid within one container).
pub fn reorder_children(
    parent: &impl IsA<gtk::Widget>,
    widgets: impl IntoIterator<Item = gtk::Widget>,
) {
    let mut previous: Option<gtk::Widget> = None;
    for widget in widgets {
        let target = widget
            .parent()
            .unwrap_or_else(|| parent.clone().upcast());
        // Only chain to the previous widget when it lives in the same
        // container; otherwise start a fresh ordering run.
        let sibling = previous
            .clone()
            .filter(|prev| prev.parent().as_ref() == Some(&target));
        widget.insert_after(&target, sibling.as_ref());
        previous = Some(widget);
    }
}
