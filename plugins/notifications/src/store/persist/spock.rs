use super::*;
use crate::dbus::ingress::IngressedNotification;
use crate::store::{NotificationOp, State, process_op, restore_notification};
use serde_json::json;
#[path = "../../../../../spec/trace.rs"]
mod trace;

#[test]
fn failed_panel_replacement_preserves_last_commit() {
    let dir = tempfile::tempdir().expect("panel directory");
    let path = dir.path().join("panel.db");
    let mut db = open(&path).expect("open");
    let mut trace = trace::Trace::new("atomic_panel_retry");
    let mut observe = |db: &Connection, action| {
        let ids: Vec<_> = load_panel(db)
            .expect("read")
            .into_iter()
            .map(|n| n.id)
            .collect();
        trace.record(action, json!([]), json!({"ids":ids}));
        ids
    };
    let rows: Vec<_> = (1..=3)
        .map(|id| {
            let n = crate::tests::make_notification(id);
            let mut state = State::new();
            let i18n = waft_i18n::I18n::new(&[("en-US", "")]);
            process_op(&mut state, NotificationOp::Ingress(Box::new(n)), &i18n);
            snapshot_panel(&mut state).pop().expect("persisted row")
        })
        .collect();
    write_panel(&db, &rows[..2]).expect("seed");
    assert_eq!(observe(&db, "init"), [1, 2]);
    db.execute_batch(
        "CREATE TEMP TRIGGER fail_second BEFORE INSERT ON panel_notifications
        WHEN NEW.position = 1 BEGIN SELECT RAISE(ABORT, 'fixture interruption'); END;",
    )
    .expect("inject failure");
    let error = write_panel(&db, &rows[1..]).expect_err("second insert must fail");
    assert!(error.to_string().contains("fixture interruption"));
    drop(db);
    db = open(&path).expect("restart");
    assert_eq!(observe(&db, "interrupted"), [1, 2]);
    write_panel(&db, &rows[1..]).expect("retry");
    assert_eq!(observe(&db, "commit"), [2, 3]);
}

fn replay(name: &str, inputs: &[(&str, u64)]) {
    let dir = tempfile::tempdir().expect("panel directory");
    let path = dir.path().join("panel.db");
    let mut db = open(&path).expect("open");
    let mut state = State::new();
    let i18n = waft_i18n::I18n::new(&[("en-US", "")]);
    let mut trace = trace::Trace::new(name);
    for (action, id) in std::iter::once(("init", 0)).chain(inputs.iter().copied()) {
        let op = match action {
            "init" => None,
            "post" | "replace" => {
                let mut n = IngressedNotification {
                    app_name: Some(Arc::from("fixture")),
                    actions: vec![],
                    created_at: std::time::SystemTime::now(),
                    description: Arc::from("body"),
                    icon: None,
                    id,
                    hints: Default::default(),
                    replaces_id: (action == "replace").then_some(1),
                    title: Arc::from("title"),
                    ttl: Some(1000),
                };
                n.hints.transient = id == 3;
                Some(NotificationOp::Ingress(Box::new(n)))
            }
            "dismiss" => Some(NotificationOp::NotificationDismiss(id)),
            "expire" => Some(NotificationOp::TtlExpiry(vec![id])),
            "restart" => {
                drop(db);
                db = open(&path).expect("reopen");
                state = State::new();
                for n in load_panel(&db).expect("reload") {
                    assert!(n.suppress_toast);
                    restore_notification(&mut state, n);
                }
                None
            }
            _ => panic!("unknown panel input"),
        };
        if let Some(op) = op {
            process_op(&mut state, op, &i18n);
            write_panel(&db, &snapshot_panel(&mut state)).expect("write");
        }
        let visible: Vec<_> = state.panel_notifications.keys().copied().collect();
        let grouped: Vec<_> = state
            .groups
            .values()
            .flat_map(|group| group.get_top().keys().copied())
            .collect();
        let durable: Vec<_> = load_panel(&db)
            .expect("read")
            .into_iter()
            .map(|n| n.id)
            .collect();
        let args = if matches!(action, "post" | "expire" | "dismiss") {
            json!([id])
        } else {
            json!([])
        };
        trace.record(
            action,
            args,
            json!({"visible":visible,"grouped":grouped,"durable":durable}),
        );
        assert_eq!(visible, grouped);
        assert_eq!(visible.len(), state.notifications.len());
        assert_eq!(
            durable,
            visible
                .into_iter()
                .filter(|&id| id != 3)
                .collect::<Vec<_>>()
        );
    }
    assert!(state.notifications.is_empty() && state.groups.is_empty());
}

#[test]
fn expiry_for_replaced_id_does_not_remove_successor() {
    replay(
        "panel_replace",
        &[("post", 1), ("replace", 2), ("expire", 1), ("dismiss", 2)],
    );
}

#[test]
fn transient_and_dismissed_rows_stay_gone_across_restart() {
    replay(
        "panel_restart",
        &[
            ("post", 1),
            ("post", 2),
            ("post", 3),
            ("dismiss", 1),
            ("restart", 0),
            ("dismiss", 2),
            ("restart", 0),
        ],
    );
}
