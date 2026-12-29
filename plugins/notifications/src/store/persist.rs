//! SQLite persistence for the notification panel.
//!
//! The panel is written through to `~/.local/state/waft/notifications.db`
//! (XDG state home) so a daemon restart keeps the notification center
//! populated. Persisted notifications restore with `suppress_toast = true`:
//! they refill the panel without replaying toasts. Transient notifications
//! are never persisted.

use std::path::PathBuf;

use std::sync::Arc;

use anyhow::{Context, Result};
use base64::Engine as _;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use waft_plugin::StateLocker;

use super::types::Notification;

/// Panel rows are persisted in display order; the cap matches the runtime cap
/// in the plugin so the restored panel never exceeds what the runtime keeps.
pub const MAX_RESTORED: usize = 100;

/// Database file location (`~/.local/state/waft/notifications.db`).
fn db_path() -> Option<PathBuf> {
    dirs::state_dir().map(|d| d.join("waft").join("notifications.db"))
}

/// Directory holding notification preview images, next to the database.
pub(crate) fn images_dir() -> Option<PathBuf> {
    dirs::state_dir().map(|d| d.join("waft").join("notifications").join("images"))
}

/// Encode a spec `image-data` payload as PNG into the images dir, returning
/// the file path. Returns None when the payload is unsupported or the disk
/// write fails - preview images must never break notification delivery.
pub fn write_image_png(
    id: u64,
    image: &crate::dbus::image::RawImage,
) -> Option<PathBuf> {
    // Paranoia cap: reject absurd payloads before encoding.
    if image.bytes.len() > 16 * 1024 * 1024 {
        return None;
    }
    let bytes = image.encode_png()?;
    let dir = images_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{id}.png"));
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

/// Remove preview images whose notification is no longer in the panel.
pub(crate) fn prune_images(referenced_ids: &[u64]) {
    let Some(dir) = images_dir() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".png") else {
            continue;
        };
        let Ok(id) = stem.parse::<u64>() else {
            continue;
        };
        if !referenced_ids.contains(&id)
            && std::fs::remove_file(entry.path()).is_err()
        {
            log::debug!("[notifications/persist] failed to prune {}", entry.path().display());
        }
    }
}

/// Open (or create) the database with a WAL journal for cheap write-throughs.
fn open(path: &std::path::Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create state dir {}", parent.display()))?;
    }
    let conn = Connection::open(path)
        .with_context(|| format!("open notification db {}", path.display()))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS panel_notifications (
             id            INTEGER PRIMARY KEY,
             position      INTEGER NOT NULL,
             title         TEXT NOT NULL,
             description   TEXT NOT NULL,
             app_ident     TEXT NOT NULL,
             app_title     TEXT,
             urgency       TEXT NOT NULL,
             resident      INTEGER NOT NULL,
             transient     INTEGER NOT NULL,
             suppress_toast INTEGER NOT NULL,
             ttl           INTEGER,
             created_at_ms INTEGER NOT NULL,
             workspace     TEXT,
             actions       TEXT NOT NULL,
             icon_hints    TEXT NOT NULL
         )",
    )?;
    Ok(conn)
}

#[derive(Clone, Serialize, Deserialize)]
struct PersistedAction {
    key: String,
    label: String,
}

#[derive(Clone, Serialize, Deserialize)]
enum PersistedIcon {
    /// Raw image bytes, base64 encoded.
    Bytes(String),
    FilePath(String),
    Themed(String),
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PersistedNotification {
    id: u64,
    title: String,
    description: String,
    app_ident: String,
    app_title: Option<String>,
    urgency: String,
    resident: bool,
    transient: bool,
    ttl: Option<u64>,
    created_at_ms: u64,
    workspace: Option<String>,
    actions: Vec<PersistedAction>,
    icon_hints: Vec<PersistedIcon>,
}

impl PersistedNotification {
    fn from_notification(n: &Notification) -> Self {
        Self {
            id: n.id,
            title: n.title.to_string(),
            description: n.description.to_string(),
            app_ident: n.app_ident().to_string(),
            app_title: n
                .app
                .as_ref()
                .and_then(|a| a.title.as_ref().map(std::string::ToString::to_string)),
            urgency: match n.urgency {
                crate::types::NotificationUrgency::Low => "low".into(),
                crate::types::NotificationUrgency::Normal => "normal".into(),
                crate::types::NotificationUrgency::Critical => "critical".into(),
            },
            resident: n.resident,
            transient: n.transient,
            ttl: n.ttl,
            created_at_ms: n
                .created_at
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            workspace: n.workspace.as_ref().map(std::string::ToString::to_string),
            actions: n
                .actions
                .iter()
                .map(|a| PersistedAction {
                    key: a.key.to_string(),
                    label: a.label.to_string(),
                })
                .collect(),
            icon_hints: n
                .icon_hints
                .iter()
                .map(|icon| match icon {
                    crate::types::NotificationIcon::Bytes(b) => {
                        PersistedIcon::Bytes(base64::engine::general_purpose::STANDARD.encode(b))
                    }
                    crate::types::NotificationIcon::FilePath(p) => {
                        PersistedIcon::FilePath(p.to_string_lossy().into_owned())
                    }
                    crate::types::NotificationIcon::Themed(t) => {
                        PersistedIcon::Themed(t.to_string())
                    }
                })
                .collect(),
        }
    }
}

fn urgency_from_str(s: &str) -> crate::types::NotificationUrgency {
    match s {
        "low" => crate::types::NotificationUrgency::Low,
        "critical" => crate::types::NotificationUrgency::Critical,
        _ => crate::types::NotificationUrgency::Normal,
    }
}

/// Persist the whole panel in one transaction (≤ 100 rows, cheap).
///
/// Rows are stored in panel order; on load the tail beyond `MAX_RESTORED` is
/// dropped so the database never grows beyond the runtime cap.
fn write_panel(conn: &Connection, rows: &[PersistedNotification]) -> Result<()> {
    let rows = &rows[rows.len().saturating_sub(MAX_RESTORED)..];
    // Never expose or restore a partially replaced snapshot after a failed write.
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM panel_notifications", [])?;
    for (position, row) in rows.iter().enumerate() {
        tx.execute(
            "INSERT INTO panel_notifications (
                 id, position, title, description, app_ident, app_title,
                 urgency, resident, transient, suppress_toast, ttl,
                 created_at_ms, workspace, actions, icon_hints
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            rusqlite::params![
                row.id as i64,
                position as i64,
                row.title,
                row.description,
                row.app_ident,
                row.app_title,
                row.urgency,
                row.resident,
                row.transient,
                // Restored notifications never replay toasts.
                true,
                row.ttl.map(|t| t as i64),
                row.created_at_ms as i64,
                row.workspace,
                serde_json::to_string(&row.actions)?,
                serde_json::to_string(&row.icon_hints)?,
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Highest notification id present in the database, so the D-Bus id allocator
/// can start above restored rows instead of colliding with them.
fn max_id(conn: &Connection) -> u64 {
    conn.query_row(
        "SELECT COALESCE(MAX(id), 0) FROM panel_notifications",
        [],
        |row| row.get::<_, i64>(0),
    )
    .map(|v| v.max(0) as u64)
    .unwrap_or(0)
}

/// Load persisted panel notifications (in panel order) back into
/// [`Notification`] values, ready for `restore_notification`.
fn load_panel(conn: &Connection) -> Result<Vec<Notification>> {
    let mut stmt = conn.prepare(
        "SELECT id, title, description, app_ident, app_title, urgency, \
                resident, transient, suppress_toast, ttl, created_at_ms, \
                workspace, actions, icon_hints \
         FROM panel_notifications \
         ORDER BY position ASC",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let actions_json: String = row.get("actions")?;
        let icons_json: String = row.get("icon_hints")?;
        let actions: Vec<PersistedAction> = serde_json::from_str(&actions_json)
            .context("decode persisted actions")?;
        let icons: Vec<PersistedIcon> =
            serde_json::from_str(&icons_json).context("decode persisted icon hints")?;
        let title: String = row.get("title")?;
        let description: String = row.get("description")?;
        let app_ident: String = row.get("app_ident")?;
        let app_title: Option<String> = row.get("app_title")?;
        let urgency: String = row.get("urgency")?;
        let resident: i64 = row.get("resident")?;
        let transient: i64 = row.get("transient")?;
        let suppress_toast: i64 = row.get("suppress_toast")?;
        let ttl: Option<i64> = row.get("ttl")?;
        let created_at_ms: i64 = row.get("created_at_ms")?;
        let workspace: Option<String> = row.get("workspace")?;
        let id: i64 = row.get("id")?;

        let icon_hints = icons
            .into_iter()
            .map(|icon| match icon {
                PersistedIcon::Bytes(b64) => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .unwrap_or_default();
                    crate::types::NotificationIcon::Bytes(bytes)
                }
                PersistedIcon::FilePath(p) => crate::types::NotificationIcon::FilePath(p.into()),
                PersistedIcon::Themed(t) => crate::types::NotificationIcon::Themed(t),
            })
            .collect();
        let actions = actions
            .into_iter()
            .map(|a| crate::types::NotificationAction {
                key: a.key.into(),
                label: a.label.into(),
            })
            .collect();

        out.push(Notification {
            id: id.max(0) as u64,
            replaces_id: None,
            title: title.into(),
            description: description.into(),
            app: Some(crate::types::AppIdent {
                ident: app_ident.into(),
                title: app_title.map(Into::into),
            }),
            created_at: std::time::UNIX_EPOCH
                + std::time::Duration::from_millis(created_at_ms.max(0) as u64),
            icon_hints,
            actions,
            resident: resident != 0,
            suppress_toast: suppress_toast != 0,
            transient: transient != 0,
            ttl: ttl.map(|t| t.max(0) as u64),
            urgency: urgency_from_str(&urgency),
            workspace: workspace.map(Into::into),
        });
    }
    Ok(out)
}

/// Snapshot the panel (oldest -> newest) as persistable rows. Transient
/// notifications are skipped; they must not survive a restart. Cheap string
/// clones only, so callers can release the state lock before disk I/O.
fn snapshot_panel(state: &mut super::types::State) -> Vec<PersistedNotification> {
    state
        .panel_notifications
        .keys()
        .filter_map(|id| state.notifications.get(id))
        .filter(|n| !n.transient)
        .map(PersistedNotification::from_notification)
        .collect()
}

/// Shared write-through handle for the panel database.
///
/// Cloned between the plugin (action paths), the ingress task, and the TTL
/// loop. All errors are logged and swallowed: persistence must never break
/// notification delivery.
#[derive(Clone)]
pub struct PanelPersistence {
    state: Arc<std::sync::Mutex<super::types::State>>,
    conn: Arc<std::sync::Mutex<Option<Connection>>>,
}

impl PanelPersistence {
    /// Open the database at the default location, or run disabled when the
    /// path is unavailable or the file cannot be opened.
    pub fn open(state: Arc<std::sync::Mutex<super::types::State>>) -> Self {
        let conn = db_path()
            .and_then(|p| open(&p).ok())
            .map(Some)
            .unwrap_or_else(|| {
                log::warn!("[notifications/persist] database unavailable, running without persistence");
                None
            });
        Self {
            state,
            conn: Arc::new(std::sync::Mutex::new(conn)),
        }
    }

    /// Disabled handle (tests).
    pub fn disabled(state: Arc<std::sync::Mutex<super::types::State>>) -> Self {
        Self {
            state,
            conn: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Write-through the current panel. Snapshot under the state lock, disk
    /// write under the database lock, never both.
    pub fn sync(&self) {
        let rows = {
            let mut guard = self.state.lock_or_recover();
            snapshot_panel(&mut guard)
        };
        let conn_guard = self.conn.lock_or_recover();
        if let Some(conn) = conn_guard.as_ref() {
            if let Err(e) = write_panel(conn, &rows) {
                log::warn!("[notifications/persist] write failed: {e}");
            } else {
                prune_images(&rows.iter().map(|r| r.id).collect::<Vec<_>>());
            }
        }
    }

    /// Restore persisted rows into the state and return the next free
    /// notification id (max restored id + 1).
    pub fn restore(&self) -> u64 {
        let conn_guard = self.conn.lock_or_recover();
        let Some(conn) = conn_guard.as_ref() else {
            return 1;
        };
        let loaded = match load_panel(conn) {
            Ok(rows) => rows,
            Err(e) => {
                log::warn!("[notifications/persist] load failed: {e}");
                return 1;
            }
        };
        let next_id = max_id(conn).saturating_add(1);
        drop(conn_guard);

        let mut guard = self.state.lock_or_recover();
        for n in loaded {
            super::manager::restore_notification(&mut guard, n);
        }
        log::info!(
            "[notifications/persist] restored {} notifications, next id {next_id}",
            guard.panel_notifications.len()
        );
        next_id
    }
}

#[cfg(test)]
mod spock;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{NotificationAction, NotificationIcon, NotificationUrgency};
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    fn snapshot_panel_rows<'a>(items: impl IntoIterator<Item = &'a Notification>) -> Vec<PersistedNotification> {
        items
            .into_iter()
            .filter(|n| !n.transient)
            .map(PersistedNotification::from_notification)
            .collect()
    }

    fn sample(id: u64) -> Notification {
        Notification {
            actions: vec![NotificationAction {
                key: "default".into(),
                label: "Open".into(),
            }],
            app: Some(crate::types::AppIdent {
                ident: "slack_cookielab".into(),
                title: Some("Slack".into()),
            }),
            created_at: UNIX_EPOCH + Duration::from_millis(1_700_000_000_000),
            description: "body".into(),
            icon_hints: vec![
                NotificationIcon::Bytes(vec![1, 2, 3]),
                NotificationIcon::FilePath("/tmp/icon.png".into()),
                NotificationIcon::Themed("slack".into()),
            ],
            id,
            replaces_id: None,
            resident: true,
            suppress_toast: false,
            title: "hello".into(),
            transient: false,
            ttl: None,
            urgency: NotificationUrgency::Critical,
            workspace: Some("cookielab".into()),
        }
    }

    #[test]
    fn write_load_roundtrip_preserves_fields() {
        let conn = open(std::path::Path::new(":memory:")).expect("db");
        let n = sample(7);
        let rows = snapshot_panel_rows(&[n]);
        write_panel(&conn, &rows).expect("write");
        assert_eq!(max_id(&conn), 7);

        let loaded = load_panel(&conn).expect("load");
        assert_eq!(loaded.len(), 1);
        let n = &loaded[0];
        assert_eq!(n.id, 7);
        assert_eq!(n.title.to_string(), "hello");
        assert_eq!(n.app.as_ref().expect("app").ident.to_string(), "slack_cookielab");
        assert_eq!(n.urgency, NotificationUrgency::Critical);
        assert!(n.resident);
        // Restored rows never replay toasts.
        assert!(n.suppress_toast);
        assert!(matches!(
            n.icon_hints.first(),
            Some(NotificationIcon::Bytes(_))
        ));
        assert_eq!(n.actions.len(), 1);
    }

    #[test]
    fn panel_order_survives_and_cap_trims_head() {
        let conn = open(std::path::Path::new(":memory:")).expect("db");
        let items: Vec<Notification> = (0..MAX_RESTORED as u64 + 5).map(sample).collect();
        let rows = snapshot_panel_rows(&items);
        write_panel(&conn, &rows).expect("write");

        let loaded = load_panel(&conn).expect("load");
        assert_eq!(loaded.len(), MAX_RESTORED);
        // Oldest rows are dropped, order preserved: first loaded is id 5.
        assert_eq!(loaded.first().expect("first").id, 5);
        assert_eq!(loaded.last().expect("last").id, MAX_RESTORED as u64 + 4);
        assert_eq!(max_id(&conn), MAX_RESTORED as u64 + 4);
    }

    #[test]
    fn restore_rebuilds_panel_and_groups() {
        use crate::store::{process_op, restore_notification, NotificationOp, State};
        use crate::dbus::ingress::IngressedNotification;

        fn ingress(id: u64) -> IngressedNotification {
            IngressedNotification {
                app_name: Some(Arc::from("test-app")),
                actions: vec![],
                created_at: std::time::SystemTime::now(),
                description: Arc::from("body"),
                icon: None,
                id,
                hints: Default::default(),
                replaces_id: None,
                title: Arc::from("title"),
                ttl: None,
            }
        }

        static I18N: std::sync::LazyLock<waft_i18n::I18n> =
            std::sync::LazyLock::new(|| waft_i18n::I18n::new(&[("en-US", "")]));
        let i18n: &waft_i18n::I18n = &I18N;
        let conn = open(std::path::Path::new(":memory:")).expect("db");
        let mut state = State::new();
        process_op(&mut state, NotificationOp::Ingress(Box::new(ingress(1))), i18n);
        process_op(&mut state, NotificationOp::Ingress(Box::new(ingress(2))), i18n);
        let rows = snapshot_panel(&mut state);
        write_panel(&conn, &rows).expect("write");

        // Fresh state after a restart
        let mut restored = State::new();
        for n in load_panel(&conn).expect("load") {
            restore_notification(&mut restored, n);
        }
        assert_eq!(restored.panel_notifications.len(), 2);
        assert!(restored.notifications.contains_key(&1));
        assert!(restored.notifications.contains_key(&2));
        assert!(!restored.groups.is_empty());
        // Restored rows never replay toasts
        assert!(restored
            .notifications
            .values()
            .all(|n| n.suppress_toast));
    }

    #[test]
    fn transient_rows_are_never_written() {
        let conn = open(std::path::Path::new(":memory:")).expect("db");
        let mut n = sample(1);
        n.transient = true;
        let rows = snapshot_panel_rows(&[n]);
        write_panel(&conn, &rows).expect("write");
        assert!(load_panel(&conn).expect("load").is_empty());
    }

    #[test]
    fn empty_panel_clears_table() {
        let conn = open(std::path::Path::new(":memory:")).expect("db");
        let n = sample(1);
        let rows = snapshot_panel_rows(&[n]);
        write_panel(&conn, &rows).expect("write");
        write_panel(&conn, &[]).expect("write");
        assert!(load_panel(&conn).expect("load").is_empty());
        assert_eq!(max_id(&conn), 0);
    }
}
