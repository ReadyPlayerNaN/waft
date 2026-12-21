//! Niri workspace activation and event-driven app-session snapshots.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::time::timeout;

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const IPC_TIMEOUT: Duration = Duration::from_secs(2);

type Replies = Lines<BufReader<UnixStream>>;

async fn request(request: Value) -> Result<(Value, Replies)> {
    let (reply, lines) = timeout(IPC_TIMEOUT, async {
        let socket = std::env::var_os("NIRI_SOCKET")
            .ok_or("not running in a Niri session (NIRI_SOCKET is unset)")?;
        let mut stream = UnixStream::connect(socket).await?;
        stream.write_all(format!("{request}\n").as_bytes()).await?;
        let mut lines = BufReader::new(stream).lines();
        let line = lines
            .next_line()
            .await?
            .ok_or("Niri closed the IPC connection")?;
        let reply: std::result::Result<Value, String> = serde_json::from_str(&line)?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>((reply?, lines))
    })
    .await
    .map_err(|_| "Niri did not reply in time")??;
    Ok((reply, lines))
}

async fn action(action: Value) -> Result<()> {
    let (reply, _connection) = request(json!({"Action": action})).await?;
    if reply != "Handled" {
        return Err("unexpected Niri action response".into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct Workspace {
    id: u64,
    idx: u8,
    name: Option<String>,
    output: Option<String>,
    #[serde(rename = "is_focused")]
    focused: bool,
}

#[derive(Deserialize)]
struct Window {
    id: u64,
    app_id: Option<String>,
    workspace_id: Option<u64>,
    pid: Option<u32>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Snapshot {
    workspace: String,
    apps: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pending: BTreeSet<String>,
}

impl Snapshot {
    fn observe(&mut self, mut mapped: BTreeSet<String>) {
        self.pending.retain(|app| !mapped.contains(app));
        mapped.extend(self.pending.iter().cloned());
        self.apps = mapped;
    }

    fn load(path: &Path) -> Result<Option<Self>> {
        match File::open(path) {
            Ok(file) => Ok(Some(serde_json::from_reader(file)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn write(&self, path: &Path) -> Result<()> {
        let mut file =
            tempfile::NamedTempFile::new_in(path.parent().ok_or("missing state directory")?)?;
        serde_json::to_writer(&mut file, self)?;
        file.persist(path)?;
        Ok(())
    }
}

fn lock(path: &Path) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn empty_workspace(workspaces: &[Workspace], windows: &[Window]) -> Option<u64> {
    let output = workspaces
        .iter()
        .find(|space| space.focused)?
        .output
        .as_ref()?;
    workspaces
        .iter()
        .filter(|space| space.output.as_ref() == Some(output) && space.name.is_none())
        .filter(|space| !windows.iter().any(|win| win.workspace_id == Some(space.id)))
        .max_by_key(|space| space.idx)
        .map(|space| space.id)
}

async fn workspaces() -> Result<Vec<Workspace>> {
    let (reply, _) = request(json!("Workspaces")).await?;
    Ok(serde_json::from_value(reply["Workspaces"].clone())?)
}

fn named_workspace(spaces: &[Workspace], name: &str) -> Option<u64> {
    spaces
        .iter()
        .find(|space| space.name.as_deref() == Some(name))
        .map(|space| space.id)
}

pub(crate) async fn activate(
    workspace: &str,
    base: &Path,
    mut launch: impl FnMut(&Path, &str) -> std::result::Result<std::process::Command, String>,
) -> Result<()> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is unset")?;
    // Only workspace setup and tracker handoff need serialization.
    let setup_guard = lock(&PathBuf::from(&runtime).join("waft-project-activate.lock"))?
        .ok_or("another project is opening; try again when it finishes")?;
    let spaces = workspaces().await?;
    let state = base.join("workspace.json");
    let existing = named_workspace(&spaces, workspace);
    let control = control_path(base)?;
    stop_tracker(&control).await?;
    let saved = Snapshot::load(&state)?;
    let id = match existing {
        Some(id) => id,
        None => {
            let (reply, _) = request(json!("Windows")).await?;
            let windows: Vec<Window> = serde_json::from_value(reply["Windows"].clone())?;
            let id = empty_workspace(&spaces, &windows)
                .ok_or("no empty Niri workspace on the focused output")?;
            // Naming Niri's empty workspace makes it persistent for this compositor session.
            // Address it by ID, never by the changing index or current focus.
            action(json!({"SetWorkspaceName": {"name": workspace, "workspace": {"Id": id}}}))
                .await?;
            named_workspace(&workspaces().await?, workspace)
                .ok_or("Niri did not create the named workspace")?
        }
    };
    action(json!({"FocusWorkspace": {"reference": {"Id": id}}})).await?;
    if !workspaces()
        .await?
        .iter()
        .any(|space| space.id == id && space.focused)
    {
        return Err("Niri did not focus the project workspace".into());
    }
    if let Some(last) = &saved
        && (existing.is_none() || last.workspace != workspace)
    {
        Snapshot {
            workspace: workspace.into(),
            apps: last.apps.clone(),
            pending: last.apps.clone(),
        }
        .write(&state)?;
    }
    start_tracker(&state, workspace).await?;
    drop(setup_guard);
    let Some(saved) = saved.filter(|s| existing.is_none() && !s.apps.is_empty()) else {
        return Ok(());
    };
    // Subscribe before dispatch so even windows mapped before gio exits are seen.
    let (_, mut events) = request(json!("EventStream")).await?;
    let mut scopes = BTreeMap::new();
    let mut dispatched = BTreeSet::new();
    let mut failures = Vec::new();
    let mut launches = Vec::new();
    for app in &saved.apps {
        let unit = format!("waft-restore-{}.scope", uuid::Uuid::new_v4());
        let command = desktop_file(app)
            .ok_or_else(|| format!("no installed launcher for {app}"))
            .and_then(|path| launch(&path, &unit));
        let command = match command {
            Ok(command) => command,
            Err(e) => {
                failures.push(e);
                continue;
            }
        };
        scopes.insert(unit, app.clone());
        dispatched.insert(app.clone());
        launches.push(async move {
            let mut command = tokio::process::Command::from(command);
            command.kill_on_drop(true);
            match timeout(Duration::from_secs(5), command.status()).await {
                Ok(Ok(status)) if status.success() => Ok(app.clone()),
                Ok(Ok(status)) => Err(format!("{app}: launcher exited with {status}")),
                Ok(Err(e)) => Err(format!("{app}: {e}")),
                Err(_) => Err(format!("{app}: launcher timed out")),
            }
        });
    }
    let (results, placement) = tokio::join!(
        futures_util::future::join_all(launches),
        timeout(
            Duration::from_secs(8),
            place_windows(&mut events, id, &scopes, &mut dispatched)
        )
    );
    for (app, result) in saved
        .apps
        .iter()
        .filter(|a| scopes.values().any(|v| v == *a))
        .zip(results)
    {
        if let Err(e) = result {
            dispatched.remove(app);
            failures.push(e);
        }
    }
    if let Ok(Err(e)) = placement {
        failures.push(e.to_string());
    }
    failures.extend(dispatched.into_iter().map(|app| {
        format!("{app}: launcher ran but no attributable window confirmed on the workspace")
    }));
    if !failures.is_empty() {
        return Err(format!(
            "Workspace opened, but some apps could not be restored: {}",
            failures.join("; ")
        )
        .into());
    }
    Ok(())
}

/// Match only processes in this restore's freshly allocated systemd scopes.
/// Neither app ID nor being inside the project slice identifies a particular launch.
async fn place_windows(
    events: &mut Replies,
    workspace: u64,
    scopes: &BTreeMap<String, String>,
    outstanding: &mut BTreeSet<String>,
) -> Result<()> {
    let mut considered = BTreeSet::new();
    while !outstanding.is_empty() {
        let line = events
            .next_line()
            .await?
            .ok_or("Niri disconnected during restore")?;
        let event: Value = serde_json::from_str(&line)?;
        let Some(value) = event.pointer("/WindowOpenedOrChanged/window") else {
            continue;
        };
        let win: Window = serde_json::from_value(value.clone())?;
        let (Some(pid), Some(app)) = (win.pid, win.app_id) else {
            continue;
        };
        if !outstanding.contains(&app) {
            continue;
        }
        let Ok(group) = std::fs::read_to_string(format!("/proc/{pid}/cgroup")) else {
            continue;
        };
        if !group
            .lines()
            .filter_map(|line| line.strip_prefix("0::"))
            .flat_map(|path| path.split('/'))
            .any(|part| scopes.get(part) == Some(&app))
        {
            continue;
        }
        let first = considered.insert(win.id);
        let (reply, _) = request(json!("Windows")).await?;
        let current: Vec<Window> = serde_json::from_value(reply["Windows"].clone())?;
        let Some(now) = current
            .iter()
            .find(|w| w.id == win.id && w.pid == Some(pid) && w.app_id.as_ref() == Some(&app))
        else {
            continue;
        };
        if now.workspace_id == Some(workspace) {
            outstanding.remove(&app);
        } else if first && now.workspace_id.is_some() && now.workspace_id == win.workspace_id {
            // Never chase a user move. Niri has no conditional move IPC: a move
            // racing the request itself cannot be excluded.

            action(json!({"MoveWindowToWorkspace": {"window_id": win.id, "reference": {"Id": workspace}, "focus": false}})).await?;
        }
    }
    Ok(())
}

fn control_path(base: &Path) -> Result<PathBuf> {
    let meta = base.metadata()?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is unset")?;
    Ok(PathBuf::from(runtime).join(format!(
        "waft-project-{:x}-{:x}.sock",
        meta.dev(),
        meta.ino()
    )))
}

async fn stop_tracker(control: &Path) -> Result<()> {
    timeout(IPC_TIMEOUT, async {
        match UnixStream::connect(control).await {
            Ok(mut connection) => {
                let mut ack = [0];
                if connection.read(&mut ack).await? != 0 {
                    return Err("unexpected tracker acknowledgment".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                std::fs::remove_file(control)?;
            }
            Err(e) => return Err(e.into()),
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await??;
    Ok(())
}

async fn start_tracker(state: &Path, workspace: &str) -> Result<()> {
    let diagnostics = OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.with_extension("log"))?;
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .args(["project", "track-workspace"])
        .arg(state)
        .arg("--")
        .arg(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(diagnostics)
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or("tracker readiness pipe unavailable")?;
    let mut lines = BufReader::new(stdout).lines();
    if matches!(timeout(Duration::from_secs(4), lines.next_line()).await, Ok(Ok(Some(message))) if message == "ready")
    {
        // This short-lived CLI exits independently; the tracker stays with Niri's event stream.
        return Ok(());
    }
    if child.try_wait()?.is_none() {
        child.kill().await?;
    }
    Err(format!(
        "workspace tracker did not start; see {}",
        state.with_extension("log").display()
    )
    .into())
}

fn desktop_file(app: &str) -> Option<PathBuf> {
    // Interpret compositor app IDs as a single XDG desktop entry ID, not
    // as a path or a command. Never persist or replay process arguments.
    if !valid_app_id(app) {
        return None;
    }
    let user = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")));
    let system = std::env::var_os("XDG_DATA_DIRS")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let roots: Vec<_> = user
        .into_iter()
        .chain(std::env::split_paths(&system).filter(|p| p.is_absolute()))
        .map(|dir| dir.join("applications"))
        .collect();
    let canonical = app.strip_suffix(".desktop").unwrap_or(app);
    for id in [canonical.to_string(), canonical.to_ascii_lowercase()] {
        if let Some(path) = roots
            .iter()
            .find_map(|root| desktop_id_path(root, &format!("{id}.desktop")))
        {
            return Some(path);
        }
    }
    None
}

/// XDG app IDs flatten directory separators to hyphens. Try the literal
/// filename first, then split at existing directories only.
fn desktop_id_path(dir: &Path, id: &str) -> Option<PathBuf> {
    let direct = dir.join(id);
    if direct.is_file() {
        return Some(direct);
    }
    for (offset, _) in id.match_indices('-') {
        let prefix = &id[..offset];
        if prefix.is_empty() || prefix == "." || prefix == ".." {
            continue;
        }
        let child = dir.join(prefix);
        if child.is_dir()
            && let Some(path) = desktop_id_path(&child, &id[offset + 1..])
        {
            return Some(path);
        }
    }
    None
}

fn valid_app_id(app: &str) -> bool {
    !app.is_empty()
        && app.len() <= 255
        && !app.starts_with('.')
        && app
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

pub(crate) fn track(path: &Path, workspace: &str) -> Result<()> {
    let guard =
        lock(&path.with_extension("lock"))?.ok_or("another tracker owns this project snapshot")?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(track_events(path, workspace, guard))
}

async fn track_events(path: &Path, workspace: &str, guard: File) -> Result<()> {
    let (_, mut lines) = request(json!("EventStream")).await?;
    let control = control_path(path.parent().ok_or("missing project directory")?)?;
    let listener = tokio::net::UnixListener::bind(&control)?;
    let mut ready = false;
    let mut spaces = None;
    let mut windows = None::<BTreeMap<u64, Window>>;
    let mut last_id = None;

    let mut last = Snapshot::load(path)?;
    loop {
        let line = tokio::select! {
            connection = listener.accept() => {
                // Closing the accepted stream acknowledges that no more snapshot writes will occur.
                let (ack, _) = connection?;
                drop(listener);
                std::fs::remove_file(&control)?;
                drop(guard);
                drop(ack);
                return Ok(());
            }
            line = lines.next_line() => match line? { Some(line) => line, None => break },
        };
        let event: Value = serde_json::from_str(&line)?;
        if let Some(change) = event.get("WorkspacesChanged") {
            spaces = Some(serde_json::from_value::<Vec<Workspace>>(
                change["workspaces"].clone(),
            )?);
        } else if let Some(change) = event.get("WindowsChanged") {
            let current: Vec<Window> = serde_json::from_value(change["windows"].clone())?;
            windows = Some(
                current
                    .into_iter()
                    .map(|window| (window.id, window))
                    .collect(),
            );
        } else if let Some(current) = &mut windows {
            if let Some(change) = event.get("WindowOpenedOrChanged") {
                let window: Window = serde_json::from_value(change["window"].clone())?;
                current.insert(window.id, window);
            } else if let Some(id) = event
                .get("WindowClosed")
                .and_then(|change| change["id"].as_u64())
            {
                current.remove(&id);
            } else {
                continue;
            }
        }
        let (Some(spaces), Some(windows)) = (&spaces, &windows) else {
            continue;
        };
        let id = named_workspace(spaces, workspace);
        if !ready {
            if id.is_none() {
                return Err("workspace disappeared before tracking began".into());
            }
            println!("ready");
            ready = true;
        }
        if id.is_some() && last_id.is_some() && id != last_id
            && let Some(snapshot) = &mut last {
                snapshot.pending = snapshot.apps.clone();
            }
        if id.is_some() {
            last_id = id;
        }
        let Some(id) = id else { continue };
        let apps: BTreeSet<_> = windows
            .values()
            .filter(|window| window.workspace_id == Some(id))
            .filter_map(|window| window.app_id.as_deref())
            .filter(|app| desktop_file(app).is_some())
            .map(str::to_owned)
            .collect();
        let mut snapshot = Snapshot {
            workspace: workspace.into(),
            apps: BTreeSet::new(),
            pending: last.as_ref().map(|s| s.pending.clone()).unwrap_or_default(),
        };
        snapshot.observe(apps);
        if last.as_ref() != Some(&snapshot) {
            snapshot.write(path)?;
            last = Some(snapshot);
        }
    }
    log::debug!("[project] Niri event stream for {workspace:?} ended");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_only_an_empty_unnamed_workspace_on_the_focused_output() {
        let workspace = |id, idx, name: Option<&str>, output: &str, focused| Workspace {
            id,
            idx,
            name: name.map(str::to_owned),
            output: Some(output.to_owned()),
            focused,
        };
        let spaces = [
            workspace(1, 1, None, "A", true),
            workspace(2, 2, None, "A", false),
            workspace(3, 3, Some("named"), "A", false),
            workspace(4, 4, None, "B", false),
        ];
        let windows = [Window {
            id: 1,
            app_id: None,
            workspace_id: Some(1),
            pid: None,
        }];
        assert_eq!(empty_workspace(&spaces, &windows), Some(2));
        assert_eq!(empty_workspace(&spaces[..1], &windows), None);
    }

    #[test]
    fn snapshot_replaces_the_prior_app_set_including_when_empty() {
        let dir = tempfile::tempdir().expect("state directory");
        let path = dir.path().join("workspace.json");
        assert!(Snapshot::load(&path).expect("missing state").is_none());
        let mut snapshot = Snapshot {
            workspace: "work".into(),
            apps: ["org.example.App".into()].into(),
            pending: BTreeSet::new(),
        };
        snapshot.write(&path).expect("save open app");
        assert!(Snapshot::load(&path).expect("load open app").as_ref() == Some(&snapshot));
        snapshot.apps.clear();
        snapshot.write(&path).expect("save empty workspace");
        assert!(
            Snapshot::load(&path)
                .expect("load empty workspace")
                .as_ref()
                == Some(&snapshot)
        );
    }

    #[test]
    fn partial_restore_retains_unseen_apps_but_honors_confirmed_close() {
        let mut snapshot = Snapshot {
            workspace: "renamed".into(),
            apps: BTreeSet::new(),
            pending: ["A".into(), "B".into()].into(),
        };
        snapshot.observe(["A".into()].into());
        assert_eq!(snapshot.apps, ["A".into(), "B".into()].into());
        snapshot.observe(BTreeSet::new());
        assert_eq!(snapshot.apps, ["B".into()].into());
        snapshot.observe(["B".into()].into());
        snapshot.observe(BTreeSet::new());
        assert!(snapshot.apps.is_empty());
    }

    #[test]
    fn rejects_paths_and_shell_input_as_app_ids() {
        for id in ["../app", "/app", "app; other-app", "", ".hidden"] {
            assert!(!valid_app_id(id));
        }
        assert!(valid_app_id("org.example.App.desktop"));
    }
}
