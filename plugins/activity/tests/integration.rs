//! End-to-end protocol integration test.
//!
//! Acts as the stand-in for the waft central daemon: listens on a Unix
//! socket, lets the real plugin runtime connect, performs the handshake and
//! drives the plugin's actions. Everything runs against isolated database
//! and config paths, so the test never touches the user's real files.

#![allow(unsafe_code)]
// The runtime resolves its socket via the process environment before any
// task is spawned; setting it here is test setup, not a data race.
use std::path::PathBuf;

use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use waft_plugin::transport::{read_framed, write_framed};
use waft_plugin::{EntityNotifier, PluginRuntime};
use waft_protocol::handshake::{HandshakeMessage, HelloAck};
use waft_protocol::PROTOCOL_VERSION;
use waft_protocol::message::{PluginCommand, PluginMessage};
use waft_protocol::urn::Urn;
use waft_protocol::entity::activity::{ActivityStatus, ACTIVITY_STATUS_ENTITY_TYPE};
use waft_plugin_activity::store::persist::Persist;
use waft_plugin_activity::store::{self, State};
use waft_plugin_activity::{config, ActivityPlugin};

const STATUS_URN: &str = "activity/activity-status/default";

fn test_paths(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("activity-integration");
    std::fs::create_dir_all(&dir).expect("test dir");
    let pid = std::process::id();
    let db = dir.join(format!("activity-{pid}-{tag}.db"));
    let cfg = dir.join(format!("activity-{pid}-{tag}.toml"));
    // A long checkout path can exceed sockaddr_un.sun_path even for valid builds.
    let sock = std::env::temp_dir().join(format!("waft-activity-{pid}-{tag}.sock"));
    let _ = std::fs::remove_file(&sock);
    (db, cfg, sock)
}

fn build_plugin(db: &std::path::Path, cfg: &std::path::Path, notifier: EntityNotifier) -> ActivityPlugin {
    let state = std::sync::Arc::new(std::sync::Mutex::new(State::new(false, true, 300, 30)));
    let persist = Persist::open_at(db, state.clone());
    let mut plugin = ActivityPlugin::new(state, persist, None, None, notifier);
    plugin.config_path = cfg.to_path_buf();
    plugin
}

async fn next_plugin_message(
    reader: &mut OwnedReadHalf,
    label: &str,
) -> PluginMessage {
    let read = read_framed::<_, PluginMessage>(reader);
    match tokio::time::timeout(std::time::Duration::from_secs(5), read).await {
        Ok(Ok(Some(msg))) => msg,
        Ok(Ok(None)) => panic!("plugin closed the connection while waiting for {label}"),
        Ok(Err(e)) => panic!("protocol error while waiting for {label}: {e}"),
        Err(_) => panic!("timed out waiting for {label}"),
    }
}

async fn send_command(writer: &mut OwnedWriteHalf, command: PluginCommand) {
    write_framed(writer, &command)
        .await
        .expect("send command to plugin");
}

fn trigger(action: &str, params: serde_json::Value) -> PluginCommand {
    PluginCommand::TriggerAction {
        urn: Urn::parse(STATUS_URN).expect("urn"),
        action: action.to_string(),
        action_id: uuid::Uuid::new_v4(),
        params,
    }
}

/// Drain messages until an EntityUpdated for the status entity matching
/// `predicate` arrives, passing through every other message.
async fn wait_for_status<F>(
    reader: &mut OwnedReadHalf,
    label: &str,
    mut predicate: F,
) -> ActivityStatus
where
    F: FnMut(&ActivityStatus) -> bool,
{
    for _ in 0..20 {
        let msg = next_plugin_message(reader, label).await;
        if let PluginMessage::EntityUpdated { data, .. } = &msg
            && let Ok(status) = serde_json::from_value::<ActivityStatus>(data.clone())
            && predicate(&status)
        {
            return status;
        }
    }
    panic!("{label}: expected entity update never arrived");
}

async fn wait_for_action_success(reader: &mut OwnedReadHalf, label: &str) {
    for _ in 0..20 {
        let msg = next_plugin_message(reader, label).await;
        if let PluginMessage::ActionSuccess { .. } = msg {
            return;
        }
    }
    panic!("{label}: no ActionSuccess arrived");
}

/// Entity updates from the action's notify may interleave with the stop
/// response; skip them.
async fn wait_for_stop_response(reader: &mut OwnedReadHalf, label: &str) -> bool {
    for _ in 0..20 {
        let msg = next_plugin_message(reader, label).await;
        if let PluginMessage::StopResponse { can_stop } = msg {
            return can_stop;
        }
    }
    panic!("{label}: no StopResponse arrived");
}

#[tokio::test]
async fn protocol_flow_opt_in_enable_disable_and_config() {
    let (db, cfg, sock) = test_paths("protocol");
    unsafe { std::env::set_var("WAFT_DAEMON_SOCKET", &sock) };

    let listener = tokio::net::UnixListener::bind(&sock).expect("bind test daemon socket");
    let (notifier, notifier_rx) = EntityNotifier::new_pair();
    let plugin = build_plugin(&db, &cfg, notifier);
    let runtime = PluginRuntime::from_parts("activity", plugin, notifier_rx);
    let runtime_task = tokio::spawn(async move {
        // Swallowed errors would hang the test with no clue; surface them.
        if let Err(e) = runtime.run().await {
            eprintln!("[runtime] error: {e}");
        }
    });

    let (stream, _) = listener.accept().await.expect("plugin connects");
    let (mut reader, mut writer) = stream.into_split();

    // Handshake: plugin hello first, ack without derived-entity-type so
    // entity updates carry their entity_type.
    let hello = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        read_framed::<_, HandshakeMessage>(&mut reader)
            .await
            .expect("hello read")
    })
    .await
    .expect("handshake deadline")
    .expect("hello frame");
    let HandshakeMessage::Hello(hello) = hello else {
        panic!("expected Hello, got {hello:?}");
    };
    assert_eq!(hello.plugin_name.as_deref(), Some("activity"));
    write_framed(
        &mut writer,
        &HandshakeMessage::HelloAck(HelloAck {
            negotiated_version: PROTOCOL_VERSION,
            capabilities: vec![],
        }),
    )
    .await
    .expect("hello-ack");

    // Initial publication: opt-in default, nothing enabled.
    let initial = wait_for_status(&mut reader, "initial entity", |s| !s.enabled).await;
    assert!(!initial.enabled, "tracking must be opt-in");
    assert_eq!(initial.idle_threshold_s, 300);
    assert_eq!(initial.retention_days, 30);
    assert!(initial.current_app_id.is_none());

    // Enable via action.
    send_command(&mut writer, trigger("set-enabled", serde_json::json!({"enabled": true}))).await;
    wait_for_action_success(&mut reader, "set-enabled").await;
    let enabled =
        wait_for_status(&mut reader, "enabled entity", |s| s.enabled).await;
    assert!(enabled.enabled);
    assert!(!enabled.idle);
    assert!(!enabled.locked);

    // Runtime config change persists to the plugin's settings file.
    send_command(
        &mut writer,
        trigger("set-idle-threshold", serde_json::json!({"seconds": 90})),
    )
    .await;
    wait_for_action_success(&mut reader, "set-idle-threshold").await;
    let saved = config::load_from(&cfg);
    assert_eq!(saved.idle_threshold_s, 90, "threshold change must persist");
    assert!(saved.enabled, "enable change must persist");

    // CanStop is refused while recording.
    send_command(&mut writer, PluginCommand::CanStop).await;
    let can_stop = wait_for_stop_response(&mut reader, "stop while enabled").await;
    assert!(!can_stop, "must refuse to stop while recording");

    // Disable: closes nothing (no focus was ever recorded) and unblocks stop.
    send_command(&mut writer, trigger("set-enabled", serde_json::json!({"enabled": false}))).await;
    wait_for_action_success(&mut reader, "set-disabled").await;
    let _ = wait_for_status(&mut reader, "disabled entity", |s| !s.enabled).await;

    send_command(&mut writer, PluginCommand::CanStop).await;
    let can_stop = wait_for_stop_response(&mut reader, "stop when disabled").await;
    assert!(can_stop, "must allow stopping when disabled");

    // The log has no intervals: nothing focused happened, and the opt-out
    // path must not fabricate records.
    let conn = rusqlite::Connection::open_with_flags(
        &db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open test db");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM intervals", [], |row| row.get(0))
        .expect("interval count");
    assert_eq!(count, 0, "no intervals without focus events");

    let _ = ACTIVITY_STATUS_ENTITY_TYPE;
    runtime_task.abort();
}

/// The recording path end to end: focus/title/close events produce the
/// interval rows a timesheet tool later reads.
#[test]
fn focus_events_record_intervals() {
    let (db, cfg, _sock) = test_paths("record");
    let state = std::sync::Arc::new(std::sync::Mutex::new(State::new(true, true, 300, 30)));
    let persist = Persist::open_at(&db, state.clone());
    let (notifier, _notifier_rx) = EntityNotifier::new_pair();
    let mut plugin = ActivityPlugin::new(state, persist.clone(), None, None, notifier);
    plugin.config_path = cfg.to_path_buf();

    let open = |title: &str| store::WindowRef {
        id: "42".to_string(),
        app_id: "firefox".to_string(),
        title: title.to_string(),
        workspace_id: Some(1),
        project: None,
    };

    plugin.handle_event(store::Event::FocusChanged {
        window: open("Documentation"),
    });
    std::thread::sleep(std::time::Duration::from_millis(1100));
    plugin.handle_event(store::Event::TitleChanged {
        window_id: "42".to_string(),
        title: "Documentation - Rust".to_string(),
    });
    std::thread::sleep(std::time::Duration::from_millis(600));
    plugin.handle_event(store::Event::FocusClosed);

    let conn = rusqlite::Connection::open_with_flags(
        &db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open db");
    type IntervalRow = (String, Option<String>, Option<String>, i64, i64);
    let rows: Vec<IntervalRow> = conn
        .prepare("SELECT kind, app_id, title, start_ms, end_ms FROM intervals ORDER BY start_ms")
        .expect("select")
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })
        .expect("query")
        .collect::<Result<Vec<_>, rusqlite::Error>>()
        .expect("rows");

    assert_eq!(rows.len(), 2, "title change must segment into two intervals: {rows:?}");
    for (kind, app_id, title, start, end) in &rows {
        assert_eq!(kind, "active");
        assert_eq!(app_id.as_deref(), Some("firefox"));
        assert!(end > start, "interval must have positive duration");
        assert!(title.is_some(), "titles are logged by default");
    }
    assert_ne!(
        rows[0].2.as_deref(),
        rows[1].2.as_deref(),
        "segments carry their own titles"
    );

    // The `current` mirror is cleared after the last interval closed.
    let current: i64 = conn
        .query_row("SELECT COUNT(*) FROM current", [], |row| row.get(0))
        .expect("current count");
    assert_eq!(current, 0, "no interval is in progress after FocusClosed");

    // Daily total reflects the recorded active time.
    assert!(
        persist.today_active_seconds(chrono::Utc::now().timestamp_millis()) > 0,
        "recorded intervals must count toward today's total"
    );
    assert!(!cfg.exists(), "recording events must not rewrite settings");
}

#[test]
fn project_from_window_ref_is_recorded() {
    let (db, cfg, _sock) = test_paths("project");
    let state = std::sync::Arc::new(std::sync::Mutex::new(State::new(true, true, 300, 30)));
    let persist = Persist::open_at(&db, state.clone());
    let (notifier, _notifier_rx) = EntityNotifier::new_pair();
    let mut plugin = ActivityPlugin::new(state, persist.clone(), None, None, notifier);
    plugin.config_path = cfg.to_path_buf();

    plugin.handle_event(store::Event::FocusChanged {
        window: store::WindowRef {
            id: "7".to_string(),
            app_id: "code".to_string(),
            title: "README — project".to_string(),
            workspace_id: Some(1),
            project: Some("demo".to_string()),
        },
    });
    std::thread::sleep(std::time::Duration::from_millis(1100));
    plugin.handle_event(store::Event::FocusClosed);

    let conn = rusqlite::Connection::open_with_flags(
        &db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open db");
    let project: Option<String> = conn
        .query_row(
            "SELECT project FROM intervals ORDER BY start_ms DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("select project");
    assert_eq!(
        project.as_deref(),
        Some("demo"),
        "interval must carry the project container attribution"
    );
    // The current mirror (open interval) carried it too while open —
    // after FocusClosed the mirror must be empty.
    let current: i64 = conn
        .query_row("SELECT COUNT(*) FROM current", [], |row| row.get(0))
        .expect("current count");
    assert_eq!(current, 0);
}

/// Full attribution chain: a process actually running inside a
/// `waft-proj-<name>.slice` resolves to the project via its cgroup.
/// Skips gracefully when no systemd user session is available.
#[test]
fn project_resolves_from_real_slice_cgroup() {
    let started = std::process::Command::new("systemd-run")
        .args([
            "--user",
            "--quiet",
            "--slice=waft-proj-test.slice",
            "--unit=waft-project-attribution-probe",
            "/bin/sleep",
            "30",
        ])
        .output();
    let Ok(output) = started else {
        eprintln!("systemd-run unavailable — skipping");
        return;
    };
    if !output.status.success() {
        eprintln!("systemd-run failed — skipping");
        return;
    }
    let pid = || -> u64 {
        let out = std::process::Command::new("systemctl")
            .args(["--user", "show", "-P", "MainPID", "waft-project-attribution-probe.service"])
            .output()
            .expect("systemctl show");
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .expect("MainPID")
    };
    let pid = pid();
    assert!(pid > 0, "probe service must have a main pid");

    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).expect("read probe cgroup");
    let resolved = waft_plugin_activity::resolve_project_from_cgroup(&cgroup);
    assert_eq!(
        resolved.as_deref(),
        Some("test"),
        "cgroup of a slice process must resolve to the project"
    );

    let _ = std::process::Command::new("systemctl")
        .args(["--user", "stop", "waft-project-attribution-probe.service"])
        .status();
}
