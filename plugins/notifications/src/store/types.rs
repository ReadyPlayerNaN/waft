//! Notification data types.

#![allow(dead_code)] // Many fields and methods are for future UI features

use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

use super::super::dbus::ingress::IngressedNotification;
use super::super::types::{AppIdent, NotificationAction, NotificationIcon, NotificationUrgency};
use indexmap::{IndexMap, indexmap};

/// A stored notification with all its metadata.
#[derive(Debug, Clone)]
pub struct Notification {
    pub actions: Vec<NotificationAction>,
    pub app: Option<AppIdent>,
    pub created_at: SystemTime,
    pub description: Arc<str>,
    pub icon_hints: Vec<NotificationIcon>,
    pub id: u64,
    pub replaces_id: Option<u64>,
    pub resident: bool,
    pub title: Arc<str>,
    pub ttl: Option<u64>,
    pub suppress_toast: bool,
    /// `transient` hint (freedesktop spec): must not persist after initial
    /// presentation. Enforced via a bounded panel TTL; see `derive_panel_ttl`.
    pub transient: bool,
    pub urgency: NotificationUrgency,
    pub workspace: Option<Arc<str>>,
}

impl Notification {
    pub fn app_ident(&self) -> Arc<str> {
        match &self.app {
            Some(app) => app.ident.clone(),
            None => Arc::from("unknown"),
        }
    }

    pub fn app_title(&self) -> Arc<str> {
        match &self.app {
            Some(app) => match &app.title {
                Some(title) => title.clone(),
                None => Arc::from("Generic"),
            },
            None => Arc::from("Generic"),
        }
    }
}

impl Eq for Notification {}

impl PartialEq for Notification {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.urgency == other.urgency && self.created_at == other.created_at
    }
}

impl Ord for Notification {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.urgency
            .cmp(&other.urgency)
            .then(self.created_at.cmp(&other.created_at))
    }
}

impl PartialOrd for Notification {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Lifecycle state for notifications in the panel.
///
/// Simplified from the original cdylib version: animation states (Appearing, Hiding,
/// Hidden, Pending) are removed since the daemon doesn't manage GTK animations.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum ItemLifecycle {
    Visible,
    Dismissing,
    Retracting,
}

/// A group of notifications from the same application.
#[derive(Debug, Clone)]
pub struct Group {
    id: Arc<str>,
    title: Arc<str>,
    top: IndexMap<u64, ItemLifecycle>,
}

impl Group {
    pub fn new(id: Arc<str>, title: Arc<str>, initial_notif_id: u64) -> Self {
        Self {
            id,
            title,
            top: indexmap! { initial_notif_id => ItemLifecycle::Visible },
        }
    }

    pub fn get_id(&self) -> &Arc<str> {
        &self.id
    }

    pub fn get_title(&self) -> &Arc<str> {
        &self.title
    }

    pub fn get_top(&self) -> &IndexMap<u64, ItemLifecycle> {
        &self.top
    }

    pub fn get_top_mut(&mut self) -> &mut IndexMap<u64, ItemLifecycle> {
        &mut self.top
    }
}

/// Operations that can be dispatched to the notification store.
#[derive(Debug, Clone)]
pub enum NotificationOp {
    Batch(Vec<NotificationOp>),
    Ingress(Box<IngressedNotification>),
    NotificationDismiss(u64),
    NotificationRetract(u64),
    SetDnd(bool),
    TtlExpiry(Vec<u64>),
}

/// The notification state container.
#[derive(Debug, Clone)]
pub struct State {
    pub archive: IndexMap<Arc<str>, ItemLifecycle>,
    pub dnd: bool,
    pub groups: HashMap<Arc<str>, Group>,
    pub notifications: HashMap<u64, Notification>,
    pub panel_notifications: IndexMap<u64, ItemLifecycle>,
    /// Timestamp when each panel notification became visible (for TTL tracking)
    pub panel_visible_since_timestamps: IndexMap<u64, SystemTime>,
}

impl State {
    /// Create a new empty state.
    pub fn new() -> Self {
        Self {
            archive: IndexMap::new(),
            dnd: false,
            groups: HashMap::new(),
            notifications: HashMap::new(),
            panel_notifications: IndexMap::new(),
            panel_visible_since_timestamps: IndexMap::new(),
        }
    }

    pub fn get_notification(&self, id: &u64) -> Option<&Notification> {
        self.notifications.get(id)
    }

    /// Get panel notifications with their lifecycle state.
    pub fn get_panel_notifications(&self) -> Vec<(&Notification, &ItemLifecycle)> {
        self.panel_notifications
            .iter()
            .filter_map(|(k, l)| self.notifications.get(k).map(|n| (n, l)))
            .collect()
    }

    /// Get notifications grouped by app identifier.
    pub fn get_grouped_notifications(
        &self,
    ) -> HashMap<Arc<str>, Vec<(&Notification, &ItemLifecycle)>> {
        let mut grouped: HashMap<Arc<str>, Vec<(&Notification, &ItemLifecycle)>> = HashMap::new();
        let mut missing_count = 0;

        for (id, lifecycle) in &self.panel_notifications {
            if let Some(notification) = self.notifications.get(id) {
                let app_ident = notification.app_ident();
                grouped
                    .entry(app_ident)
                    .or_default()
                    .push((notification, lifecycle));
            } else {
                log::warn!(
                    "[get_grouped_notifications] Notification {id} in panel_notifications not found in notifications HashMap"
                );
                missing_count += 1;
            }
        }

        if missing_count > 0 {
            log::warn!(
                "[get_grouped_notifications] {} notifications missing from HashMap out of {} panel_notifications",
                missing_count,
                self.panel_notifications.len()
            );
        }

        // Sort notifications within each group by creation time (newest first)
        for notifications in grouped.values_mut() {
            notifications
                .sort_by_key(|(notification, _)| std::cmp::Reverse(notification.created_at));
        }

        grouped
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}
