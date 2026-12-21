//! NetBird profile and tunnel state for the NetworkManager plugin.

use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_util::StreamExt;
use inotify::{Inotify, WatchMask};
use tokio::sync::{Mutex, oneshot, watch};
use waft_plugin::{Entity, EntityNotifier};
use waft_protocol::Urn;
use waft_protocol::entity::network::{NetBirdVpn, VPN_ENTITY_TYPE, Vpn, VpnState, VpnType};

use crate::netbird_rpc::{
    AddProfile, Client, Empty, GetConfig, RemoveProfile, RenameProfile, SetConfig, SwitchProfile,
    Up,
};

const DEFAULT_PROFILE_ID: &str = "default";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(120);
pub(crate) const NM_NETBIRD_SERVICE: &str = "org.freedesktop.NetworkManager.netbird";
pub(crate) const VPN_URN_PREFIX: &str = "networkmanager/vpn/netbird/vpn/";

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Config {
    pub(crate) netbird_socket: Option<PathBuf>,
}

impl Snapshot {
    pub(crate) fn hides_nm_vpn(&self, vpn: &crate::state::VpnConnectionInfo) -> bool {
        self.discovered
            && (vpn.service_type.as_deref() == Some(NM_NETBIRD_SERVICE)
                || (vpn.generated
                    && vpn.conn_type == "wireguard"
                    && vpn.interface_name.as_ref().is_some_and(|interface| {
                        self.running_interface.as_ref() == Some(interface)
                            || self
                                .profiles
                                .iter()
                                .any(|profile| profile.interface.as_ref() == Some(interface))
                    })))
    }

    pub(crate) fn entities(&self) -> impl Iterator<Item = Entity> + '_ {
        self.profiles.iter().map(|profile| {
            let vpn = Vpn {
                name: profile.name.clone(),
                state: if self.connecting_profile.as_deref() == Some(profile.id.as_str()) {
                    VpnState::Connecting
                } else if profile.id == self.selected {
                    self.state.unwrap_or(VpnState::Disconnected)
                } else {
                    VpnState::Disconnected
                },
                vpn_type: VpnType::Vpn,
                netbird: Some(NetBirdVpn {
                    management_url: profile.management_url.clone(),
                    settings_editable: self.settings_editable && profile.management_url.is_some(),
                    profile_mutable: self.profiles_mutable && profile.management_url.is_some(),
                    sign_in_pending: self.sign_in_profile.as_deref() == Some(profile.id.as_str()),
                    unavailable_reason: self.unavailable.clone(),
                }),
                autoconnect: None,
                wg_address: None,
                wg_dns: None,
                wg_mtu: None,
                wg_endpoint: None,
                wg_allowed_ips: None,
                wg_keepalive: None,
            };
            Entity::new(
                Urn::new("networkmanager", VPN_ENTITY_TYPE, "netbird")
                    .child(VPN_ENTITY_TYPE, &profile.id),
                VPN_ENTITY_TYPE,
                &vpn,
            )
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    // Sticky across daemon outages: never hand tunnel control to NetworkManager mid-session.
    discovered: bool,
    pub(crate) profiles: Vec<Profile>,
    pub(crate) selected: String,
    connecting_profile: Option<String>,
    sign_in_profile: Option<String>,
    pub(crate) state: Option<VpnState>,
    pub(crate) running_interface: Option<String>,
    pub(crate) profiles_mutable: bool,
    pub(crate) settings_editable: bool,
    pub(crate) unavailable: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Profile {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) management_url: Option<String>,
    pub(crate) interface: Option<String>,
}

pub(crate) struct Backend {
    pub(crate) socket: PathBuf,
    pub(crate) snapshot: watch::Sender<Snapshot>,
    pub(crate) notifier: EntityNotifier,
    pub(crate) actions: Arc<Mutex<()>>,
    refresh_lock: Mutex<()>,
    status_restricted: std::sync::atomic::AtomicBool,
    pending: std::sync::Mutex<Option<PendingConnect>>,
}

struct PendingConnect {
    id: String,
    phase: ConnectPhase,
}

enum ConnectPhase {
    SignIn(oneshot::Sender<()>),
    Canceling,
    StartingTunnel,
    Reconciling,
}

impl Backend {
    pub(crate) fn new(socket: PathBuf, notifier: EntityNotifier) -> Arc<Self> {
        let backend = Arc::new(Self {
            socket,
            snapshot: watch::Sender::new(Snapshot::default()),
            notifier,
            actions: Arc::new(Mutex::new(())),
            refresh_lock: Mutex::new(()),
            status_restricted: std::sync::atomic::AtomicBool::new(false),
            pending: std::sync::Mutex::new(None),
        });
        tokio::spawn(Arc::clone(&backend).monitor());
        backend
    }

    pub(crate) async fn client(&self) -> Result<Client> {
        Client::connect(&self.socket)
            .await
            .context("NetBird daemon unavailable")
    }

    pub(crate) async fn refresh(&self, client: &Client) -> Result<()> {
        let _guard = self.refresh_lock.lock().await;
        let (listed, selected, status, features) = tokio::join!(
            client.list_profiles(Empty {}),
            client.active_profile(Empty {}),
            client.status(Empty {}),
            client.features(Empty {}),
        );
        let listed = listed.context("Could not list NetBird profiles")?;
        let selected = selected
            .ok()
            .map(|selected| selected.id)
            .filter(|id| !id.is_empty());
        let state = selected.as_ref().and_then(|_| {
            status
                .as_ref()
                .ok()
                .and_then(|status| vpn_state(&status.status))
        });
        let unavailable = if state.is_some() {
            None
        } else if status
            .as_ref()
            .is_err_and(|error| error.code() == tonic::Code::PermissionDenied)
        {
            Some(
                "NetBird did not authorize reading the selected profile's tunnel status".to_owned(),
            )
        } else {
            Some("NetBird tunnel status is unavailable".to_owned())
        };
        let running_interface = status
            .ok()
            .and_then(|status| status.running_config)
            .map(|config| config.interface_name)
            .filter(|name| !name.is_empty());
        let features = features.ok();
        let mut profiles = Vec::new();
        for profile in listed.profiles {
            if profile.id.is_empty() {
                log::warn!("[netbird] Ignoring profile without a stable ID");
                continue;
            }
            let config = match client
                .get_config(GetConfig {
                    profile_name: profile.id.clone(),
                })
                .await
            {
                Ok(config) => Some(config),
                Err(error) => {
                    log::debug!(
                        "[netbird] Could not read profile configuration: {}",
                        error.code()
                    );
                    None
                }
            };
            profiles.push(Profile {
                id: profile.id,
                name: profile.name,
                management_url: config.as_ref().map(|config| config.management_url.clone()),
                interface: config
                    .map(|config| config.interface_name)
                    .filter(|name| !name.is_empty()),
            });
        }
        profiles.sort_by(|left, right| left.id.cmp(&right.id));
        self.publish(Snapshot {
            discovered: true,
            profiles,
            selected: selected.unwrap_or_default(),
            connecting_profile: None,
            sign_in_profile: None,
            state,
            running_interface,
            profiles_mutable: features
                .as_ref()
                .is_some_and(|feature| !feature.disable_profiles),
            settings_editable: features
                .as_ref()
                .is_some_and(|feature| !feature.disable_update_settings),
            unavailable,
        });
        Ok(())
    }

    pub(crate) fn operation_pending(&self) -> bool {
        self.actions.try_lock().is_err()
    }

    pub(crate) async fn connect_profile(self: &Arc<Self>, id: &str) -> Result<()> {
        let operation = self
            .actions
            .clone()
            .try_lock_owned()
            .context("Another NetBird operation is in progress")?;
        let client = self.client().await?;
        exact_profile(&client, id).await?;
        let (active, status) =
            tokio::try_join!(client.active_profile(Empty {}), client.status(Empty {}))?;
        match vpn_state(&status.status).context("The NetBird tunnel state is unknown")? {
            VpnState::Connected if active.id == id => return Ok(()),
            VpnState::Connected => {
                // A known-invalid destination must not tear down the current tunnel.
                require_unambiguous_connect_handle(&client, id).await?;
                if let Err(error) = client.down(Empty {}).await {
                    self.reconcile_after_action(&client).await;
                    return Err(error).context("Could not disconnect the current NetBird profile");
                }
            }
            VpnState::Connecting | VpnState::Disconnecting => {
                bail!("The NetBird tunnel is changing state")
            }
            VpnState::Disconnected => (),
        }
        exact_profile(&client, id).await?;
        require_idle_selection(&client, &active.id).await?;
        require_unambiguous_connect_handle(&client, id).await?;
        let child = sign_in_command(&self.socket, id, std::env::vars_os().map(|(key, _)| key))
            .spawn()
            .context("Could not launch the NetBird client")?;
        let (cancel, canceled) = oneshot::channel();
        *self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(PendingConnect {
            id: id.into(),
            phase: ConnectPhase::SignIn(cancel),
        });
        self.notifier.notify();
        let backend = self.clone();
        tokio::spawn(async move {
            let _operation = operation;
            let sign_in = wait_for_sign_in(child, canceled, SIGN_IN_TIMEOUT).await;
            // Cancel can win between child exit and this transition.
            let mut failure = sign_in.failure();
            if let Some(id) = backend.finish_sign_in(sign_in == SignInOutcome::Authenticated) {
                let result = async {
                    crate::vpn::check_netbird_controller().await?;
                    require_idle_selection(&client, &id).await?;
                    require_unambiguous_connect_handle(&client, &id).await?;
                    client
                        .up(Up {
                            profile_name: Some(id.clone()),
                        })
                        .await?;
                    let selected = client.active_profile(Empty {}).await?;
                    ensure!(
                        selected.id == id,
                        "NetBird selected a different profile while starting the tunnel"
                    );
                    Ok::<(), anyhow::Error>(())
                }
                .await;
                if let Err(error) = result {
                    log::warn!("[netbird] Could not start the authenticated tunnel: {error}");
                    failure =
                        Some("Sign-in succeeded, but NetBird could not start the VPN tunnel.");
                }
            }
            backend.reconcile_after_action(&client).await;
            backend
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            backend.notifier.notify();
            if let Some(message) = failure {
                notify_connection_failure(message).await;
            }
        });
        Ok(())
    }

    fn finish_sign_in(&self, authenticated: bool) -> Option<String> {
        let target = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let pending = pending.as_mut()?;
            if authenticated && matches!(pending.phase, ConnectPhase::SignIn(_)) {
                pending.phase = ConnectPhase::StartingTunnel;
                Some(pending.id.clone())
            } else {
                // Keep Connect busy until refresh completes, but the child is no longer cancellable.
                pending.phase = ConnectPhase::Reconciling;
                None
            }
        };
        self.notifier.notify();
        target
    }

    pub(crate) fn cancel_sign_in(&self, id: &str) -> Result<bool> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(pending) = pending.as_mut().filter(|pending| pending.id == id) else {
            return Ok(false);
        };
        match pending.phase {
            ConnectPhase::StartingTunnel | ConnectPhase::Reconciling => return Ok(false),
            ConnectPhase::Canceling => return Ok(true),
            ConnectPhase::SignIn(_) => (),
        }
        if let ConnectPhase::SignIn(cancel) =
            std::mem::replace(&mut pending.phase, ConnectPhase::Canceling)
        {
            if cancel.send(()).is_err() {
                // The child already exited, but Canceling still prevents Up.
                log::debug!("[netbird] Canceled after sign-in process exited");
            }
            self.notifier.notify();
        }
        Ok(true)
    }

    pub(crate) async fn disconnect_profile(self: &Arc<Self>, id: &str) -> Result<()> {
        let _action = self
            .actions
            .try_lock()
            .context("Another NetBird operation is in progress")?;
        let client = self.client().await?;
        exact_profile(&client, id).await?;
        ensure!(
            target_running(&client, id).await?,
            "This NetBird profile has no active tunnel"
        );
        client
            .down(Empty {})
            .await
            .context("Could not disconnect NetBird")?;
        self.schedule_refresh();
        Ok(())
    }

    pub(crate) fn displayed_snapshot(&self) -> Snapshot {
        let mut snapshot = self.snapshot.borrow().clone();
        if self
            .status_restricted
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            snapshot.state = None;
            snapshot.unavailable = Some(
                "NetBird did not authorize following the selected profile's tunnel status"
                    .to_owned(),
            );
        }
        if let Some(pending) = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            snapshot.connecting_profile = Some(pending.id.clone());
            if matches!(pending.phase, ConnectPhase::SignIn(_)) {
                snapshot.sign_in_profile = Some(pending.id.clone());
            }
        }
        snapshot
    }

    pub(crate) async fn add(self: &Arc<Self>, params: &serde_json::Value) -> Result<String> {
        let name =
            profile_name(params.get("name")).context("A NetBird profile name is required")?;
        let management_url = management_url(params.get("management_url"))?;
        let _action = self
            .actions
            .try_lock()
            .context("Another NetBird operation is in progress")?;
        let client = self.client().await?;
        if management_url.is_some() {
            // Avoid leaving a new profile pointed at the default server when
            // policy already forbids setting the requested management URL.
            let features = client.features(Empty {}).await?;
            ensure!(
                !features.disable_update_settings,
                "NetBird policy does not allow configuring a management URL"
            );
        }
        let added = client
            .add_profile(AddProfile { profile_name: name })
            .await?;
        ensure!(
            !added.id.is_empty(),
            "NetBird did not return the new profile ID"
        );
        if let Some(management_url) = management_url
            && let Err(error) = client
                .set_config(SetConfig {
                    profile_name: added.id.clone(),
                    management_url,
                })
                .await
            {
                self.schedule_refresh();
                return Err(error).with_context(|| {
                    format!(
                        "Profile {} was created, but its management URL was not saved",
                        added.id
                    )
                });
            }
        self.schedule_refresh();
        Ok(added.id)
    }

    pub(crate) async fn update(
        self: &Arc<Self>,
        id: &str,
        params: &serde_json::Value,
    ) -> Result<()> {
        let management_url = management_url(params.get("management_url"))?;
        let name = params
            .get("name")
            .map(|name| profile_name(Some(name)))
            .transpose()?;
        ensure!(
            name.is_some() || management_url.is_some(),
            "No NetBird settings were specified"
        );
        let _action = self
            .actions
            .try_lock()
            .context("Another NetBird operation is in progress")?;
        let client = self.client().await?;
        let profile = exact_profile(&client, id).await?;
        if let Some(management_url) = management_url {
            require_not_running(&client, id).await?;
            client
                .set_config(SetConfig {
                    profile_name: id.into(),
                    management_url,
                })
                .await?;
        }
        if let Some(name) = name.filter(|name| name != &profile.name)
            && let Err(error) = client
                .rename_profile(RenameProfile {
                    handle: id.into(),
                    new_profile_name: name,
                })
                .await
            {
                self.schedule_refresh();
                return Err(error).context("Could not rename the NetBird profile");
            }
        self.schedule_refresh();
        Ok(())
    }

    pub(crate) async fn remove(self: &Arc<Self>, id: &str) -> Result<()> {
        let _action = self
            .actions
            .try_lock()
            .context("Another NetBird operation is in progress")?;
        let client = self.client().await?;
        let result = remove_profile(&client, id).await;
        // Disconnect or selection may have succeeded even if removal failed.
        self.schedule_refresh();
        result
    }

    pub(crate) fn schedule_refresh(self: &Arc<Self>) {
        let backend = self.clone();
        tokio::spawn(async move {
            match backend.client().await {
                Ok(client) => backend.reconcile_after_action(&client).await,
                Err(error) => log::warn!("[netbird] Profile action refresh unavailable: {error:#}"),
            }
        });
    }

    pub(crate) async fn reconcile_after_action(&self, client: &Client) {
        if let Err(error) = self.refresh(client).await {
            log::warn!("[netbird] Profile action finished but refresh failed: {error:#}");
        }
    }

    fn publish(&self, snapshot: Snapshot) {
        let changed = self.snapshot.send_if_modified(|previous| {
            if *previous == snapshot {
                return false;
            }
            *previous = snapshot;
            true
        });
        if changed {
            self.notifier.notify();
        }
    }

    async fn monitor(self: Arc<Self>) {
        // Profile discovery is available independently of either subscription.
        let mut delay = Duration::from_secs(1);
        loop {
            let result = async {
                wait_for_socket(&self.socket).await?;
                self.refresh(&self.client().await?).await
            }
            .await;
            match result {
                Ok(()) => break,
                Err(error) => log::debug!("[netbird] Initial discovery unavailable: {error:#}"),
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(30));
        }
        tokio::join!(
            self.monitor_feed(Feed::Status),
            self.monitor_feed(Feed::Events)
        );
    }

    async fn monitor_feed(&self, feed: Feed) {
        let mut delay = Duration::from_secs(1);
        loop {
            let Err(error) = self.consume_feed(feed, &mut delay).await else {
                break;
            };
            log::debug!("[netbird] {feed:?} stream unavailable: {error:#}");
            if matches!(feed, Feed::Status) {
                self.set_status_restricted(
                    error
                        .downcast_ref::<tonic::Status>()
                        .is_some_and(|error| error.code() == tonic::Code::PermissionDenied),
                );
                let _guard = self.refresh_lock.lock().await;
                let mut snapshot = self.snapshot.borrow().clone();
                snapshot.state = None;
                if !socket_present(&self.socket)
                    || error
                        .downcast_ref::<tonic::Status>()
                        .is_some_and(|status| status.code() == tonic::Code::Unavailable)
                {
                    snapshot.profiles_mutable = false;
                    snapshot.settings_editable = false;
                }
                snapshot.unavailable = Some("NetBird live status is unavailable".to_owned());
                self.publish(snapshot);
            }
            // Reconnect only when transport/subscription fails; never query a healthy stream on a timer.
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    }

    async fn consume_feed(&self, feed: Feed, delay: &mut Duration) -> Result<()> {
        wait_for_socket(&self.socket).await?;
        let client = self.client().await?;
        match feed {
            Feed::Status => {
                let mut stream = client.status_stream().await?;
                *delay = Duration::from_secs(1);
                // SubscribeStatus sends the current state first.
                while stream.message().await?.is_some() {
                    self.set_status_restricted(false);
                    self.refresh(&client).await?;
                }
            }
            Feed::Events => {
                let mut stream = client.event_stream().await?;
                *delay = Duration::from_secs(1);
                self.refresh(&client).await?;
                while let Some(event) = stream.message().await? {
                    if event
                        .metadata
                        .get("kind")
                        .is_some_and(|kind| kind == "profile-list-changed")
                    {
                        self.refresh(&client).await?;
                    }
                }
            }
        }
        bail!("Stream ended")
    }

    fn set_status_restricted(&self, restricted: bool) {
        if self
            .status_restricted
            .swap(restricted, std::sync::atomic::Ordering::Relaxed)
            != restricted
        {
            self.notifier.notify();
        }
    }
}

fn socket_present(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|entry| entry.file_type().is_socket())
}

/// Wait without probing the daemon when its socket is absent. If the socket's
/// parent does not exist yet, watch the closest existing ancestor first.
async fn wait_for_socket(path: &Path) -> Result<()> {
    while !socket_present(path) {
        let watched = path
            .ancestors()
            .skip(1)
            .find(|parent| parent.is_dir())
            .context("No existing parent directory for the NetBird socket")?;
        let mut relative = path.strip_prefix(watched)?.components();
        let next = relative.next().context("Missing NetBird socket filename")?;
        let watcher = Inotify::init()?;
        watcher.watches().add(
            watched,
            WatchMask::CREATE | WatchMask::MOVED_TO | WatchMask::DELETE_SELF | WatchMask::MOVE_SELF,
        )?;
        let mut events = watcher.into_event_stream([0u8; 1024])?;
        // Recheck after installing the watch to cover startup racing with registration.
        if (relative.next().is_some() && watched.join(next).is_dir()) || socket_present(path) {
            continue;
        }
        while let Some(event) = events.next().await {
            let event = event?;
            if event.name.as_deref() == Some(next.as_os_str()) || event.name.is_none() {
                break;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum Feed {
    Status,
    Events,
}

async fn notify_connection_failure(message: &str) {
    let result = tokio::time::timeout(Duration::from_secs(3), async {
        let bus = zbus::Connection::session().await?;
        let proxy = zbus::Proxy::new(
            &bus,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await?;
        proxy
            .call::<_, _, u32>(
                "Notify",
                &(
                    "Waft",
                    0u32,
                    "network-vpn-symbolic",
                    "NetBird connection failed",
                    message,
                    Vec::<String>::new(),
                    std::collections::HashMap::<String, zbus::zvariant::Value<'_>>::new(),
                    -1i32,
                ),
            )
            .await
    })
    .await;
    match result {
        Ok(Ok(_)) => (),
        Ok(Err(error)) => log::warn!("[netbird] Could not send desktop notification: {error}"),
        Err(_) => log::warn!("[netbird] Desktop notification timed out"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SignInOutcome {
    Authenticated,
    Canceled,
    Failed,
    TimedOut,
}

impl SignInOutcome {
    fn failure(self) -> Option<&'static str> {
        match self {
            Self::Authenticated | Self::Canceled => None,
            Self::Failed => Some("NetBird sign-in failed. Try connecting again."),
            Self::TimedOut => Some("NetBird sign-in timed out. Connect again to retry."),
        }
    }
}

async fn wait_for_sign_in(
    mut child: tokio::process::Child,
    mut canceled: oneshot::Receiver<()>,
    timeout: Duration,
) -> SignInOutcome {
    tokio::select! {
        biased;
        _ = &mut canceled => {
            if let Err(error) = child.kill().await {
                log::warn!("[netbird] Could not cancel sign-in: {error}");
            }
            SignInOutcome::Canceled
        },
        result = child.wait() => match result {
            Ok(status) if status.success() => SignInOutcome::Authenticated,
            Ok(status) => {
                log::warn!("[netbird] Sign-in exited with {status}");
                SignInOutcome::Failed
            }
            Err(error) => {
                log::warn!("[netbird] Could not wait for the NetBird process: {error}");
                SignInOutcome::Failed
            }
        },
        _ = tokio::time::sleep(timeout) => {
            log::warn!("[netbird] Sign-in timed out");
            if let Err(error) = child.kill().await {
                log::warn!("[netbird] Could not stop expired sign-in: {error}");
            }
            SignInOutcome::TimedOut
        },
    }
}

fn sign_in_command(
    socket: &std::path::Path,
    profile_id: &str,
    env_keys: impl IntoIterator<Item = std::ffi::OsString>,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("netbird");
    // These prefixes map to upstream CLI flags, including setup keys,
    // foreground mode, and management URL. Inherit the desktop environment,
    // but do not let shell flags change the operation Waft requested.
    for key in env_keys {
        if key.as_encoded_bytes().starts_with(b"NB_") || key.as_encoded_bytes().starts_with(b"WT_")
        {
            command.env_remove(key);
        }
    }
    command
        .arg("--daemon-addr")
        .arg(format!("unix://{}", socket.display()))
        // Unlike `up --profile`, `login --profile` never creates a missing profile.
        .args(["login", "--profile", profile_id])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    command
}

pub(crate) async fn exact_profile(
    client: &Client,
    id: &str,
) -> Result<crate::netbird_rpc::Profile> {
    client
        .list_profiles(Empty {})
        .await?
        .profiles
        .into_iter()
        .find(|profile| !id.is_empty() && profile.id == id)
        .context("NetBird profile no longer exists or is inaccessible")
}

async fn remove_profile(client: &Client, id: &str) -> Result<()> {
    exact_profile(client, id).await?;
    if client.active_profile(Empty {}).await?.id == id {
        ensure!(
            id != DEFAULT_PROFILE_ID,
            "Select another NetBird profile before removing the selected default profile"
        );
        exact_profile(client, DEFAULT_PROFILE_ID)
            .await
            .context("Could not find the default NetBird profile to select before removal")?;
        if target_running(client, id).await? {
            client
                .down(Empty {})
                .await
                .context("Could not disconnect the profile before removal")?;
        }
        let (active, status) =
            tokio::try_join!(client.active_profile(Empty {}), client.status(Empty {}))?;
        ensure!(
            active.id == id,
            "NetBird selection changed during removal; try again"
        );
        ensure!(
            vpn_state(&status.status) == Some(VpnState::Disconnected),
            "The NetBird tunnel is not disconnected; try again once it has stopped"
        );
        let selected = client
            .switch_profile(SwitchProfile {
                profile_name: Some(DEFAULT_PROFILE_ID.into()),
            })
            .await
            .context("Could not select the default NetBird profile before removal")?;
        ensure!(
            selected.id == DEFAULT_PROFILE_ID,
            "NetBird did not select the default profile"
        );
    }
    client
        .remove_profile(RemoveProfile {
            profile_name: id.into(),
        })
        .await?;
    Ok(())
}

async fn require_unambiguous_connect_handle(client: &Client, id: &str) -> Result<()> {
    let profiles = client.list_profiles(Empty {}).await?;
    check_connect_handle(&profiles.profiles, id)
}

fn check_connect_handle(profiles: &[crate::netbird_rpc::Profile], id: &str) -> Result<()> {
    ensure!(
        !id.is_empty() && profiles.iter().any(|profile| profile.id == id),
        "NetBird profile no longer exists or is inaccessible"
    );
    // NetBird falls back to names and ID prefixes when an exact ID vanishes.
    ensure!(
        profiles.iter().filter(|profile| profile.id == id).count() == 1
            && !profiles.iter().any(|profile| {
                profile.id != id && (profile.name == id || profile.id.starts_with(id))
            }),
        "This NetBird profile ID overlaps another profile's name or ID"
    );
    Ok(())
}

async fn require_idle_selection(client: &Client, selected_id: &str) -> Result<()> {
    let (active, status) =
        tokio::try_join!(client.active_profile(Empty {}), client.status(Empty {}))?;
    ensure!(
        active.id == selected_id && vpn_state(&status.status) == Some(VpnState::Disconnected),
        "The NetBird selection or tunnel changed; retry the action"
    );
    Ok(())
}

async fn target_running(client: &Client, id: &str) -> Result<bool> {
    let (active, status) =
        tokio::try_join!(client.active_profile(Empty {}), client.status(Empty {}))?;
    if active.id != id {
        return Ok(false);
    }
    match vpn_state(&status.status) {
        Some(VpnState::Disconnected) => Ok(false),
        Some(_) => Ok(true),
        None => bail!("The NetBird tunnel state is unknown"),
    }
}

async fn require_not_running(client: &Client, id: &str) -> Result<()> {
    ensure!(
        !target_running(client, id).await?,
        "Disconnect this NetBird profile before changing its connection settings"
    );
    Ok(())
}

fn profile_name(value: Option<&serde_json::Value>) -> Result<String> {
    let name = value
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .context("A nonempty NetBird profile name is required")?;
    ensure!(
        !name.chars().any(char::is_control),
        "A profile name cannot contain control characters"
    );
    Ok(name.into())
}

fn management_url(value: Option<&serde_json::Value>) -> Result<Option<String>> {
    let Some(value) = value else { return Ok(None) };
    let value = value
        .as_str()
        .context("NetBird management URL must be a string")?
        .trim();
    let parsed = url::Url::parse(value).context("Invalid NetBird management URL")?;
    ensure!(
        matches!(parsed.scheme(), "https" | "http")
            && parsed.host_str().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none(),
        "Use an HTTP(S) management server URL without credentials, query or fragment"
    );
    Ok(Some(value.into()))
}

pub(crate) fn vpn_state(status: &str) -> Option<VpnState> {
    match status.to_ascii_lowercase().as_str() {
        "connected" => Some(VpnState::Connected),
        "connecting" => Some(VpnState::Connecting),
        "disconnecting" => Some(VpnState::Disconnecting),
        "idle" | "disconnected" | "needslogin" | "loginfailed" => Some(VpnState::Disconnected),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_handle_rejects_names_and_prefixes_that_could_replace_a_missing_id() {
        let profile = |id: &str, name: &str| crate::netbird_rpc::Profile {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        let target = profile("stable", "target");
        assert!(check_connect_handle(std::slice::from_ref(&target), "stable").is_ok());
        assert!(check_connect_handle(&[profile("other", "stable")], "stable").is_err());
        for alias in [
            profile("other", "stable"),
            profile("stable123", "other"),
            profile("stable", "other"),
        ] {
            assert!(check_connect_handle(&[target.clone(), alias], "stable").is_err());
        }
    }

    fn nm_profile(
        kind: &str,
        service: Option<&str>,
        interface: Option<&str>,
        generated: bool,
    ) -> crate::state::VpnConnectionInfo {
        crate::state::VpnConnectionInfo {
            name: "ordinary VPN name".into(),
            uuid: "id".into(),
            path: "/test".into(),
            conn_type: kind.into(),
            service_type: service.map(str::to_owned),
            interface_name: interface.map(str::to_owned),
            generated,
            state: crate::state::VpnState::Disconnected,
            active_path: None,
            wg_details: None,
        }
    }

    #[tokio::test]
    async fn discovery_wakes_when_the_socket_appears_in_a_new_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let parent = dir.path().join("netbird");
        let path = parent.join("daemon.sock");
        let discovery = wait_for_socket(&path);
        tokio::pin!(discovery);
        assert!(futures_util::poll!(&mut discovery).is_pending());
        std::fs::create_dir(&parent)?;
        assert!(futures_util::poll!(&mut discovery).is_pending());
        let _listener = std::os::unix::net::UnixListener::bind(&path)?;
        tokio::time::timeout(Duration::from_secs(2), discovery).await??;
        Ok(())
    }

    #[test]
    fn networkmanager_netbird_stays_visible_until_direct_discovery() {
        let legacy = nm_profile("vpn", Some(NM_NETBIRD_SERVICE), None, false);
        let mut snapshot = Snapshot::default();
        assert!(!snapshot.hides_nm_vpn(&legacy));
        snapshot.discovered = true;
        assert!(snapshot.hides_nm_vpn(&legacy));
        snapshot.unavailable = Some("NetBird live status is unavailable".into());
        assert!(snapshot.hides_nm_vpn(&legacy));
    }

    #[test]
    fn direct_mode_hides_only_netbird_service_and_generated_netbird_interface() {
        let snapshot = Snapshot {
            discovered: true,
            profiles: vec![Profile {
                id: "profile-1".into(),
                name: "NetBird".into(),
                management_url: None,
                interface: Some("custom-nb0".into()),
            }],
            ..Snapshot::default()
        };
        assert!(snapshot.hides_nm_vpn(&nm_profile("vpn", Some(NM_NETBIRD_SERVICE), None, false)));
        assert!(snapshot.hides_nm_vpn(&nm_profile("wireguard", None, Some("custom-nb0"), true)));
        assert!(!snapshot.hides_nm_vpn(&nm_profile("wireguard", None, Some("custom-nb0"), false)));
        assert!(!snapshot.hides_nm_vpn(&nm_profile(
            "wireguard",
            None,
            Some("wt-not-netbird"),
            true
        )));
        assert!(!snapshot.hides_nm_vpn(&nm_profile(
            "vpn",
            Some("org.freedesktop.NetworkManager.openvpn"),
            None,
            false
        )));
    }

    #[tokio::test]
    #[ignore = "requires WAFT_TEST_NETBIRD_SOCKET pointing to a disposable, offline daemon"]
    async fn live_remove_selected_profile_restores_default_without_connecting() -> Result<()> {
        let socket = PathBuf::from(
            std::env::var_os("WAFT_TEST_NETBIRD_SOCKET")
                .context("Set WAFT_TEST_NETBIRD_SOCKET to a disposable NetBird socket")?,
        );
        ensure!(
            !matches!(
                socket.to_str(),
                Some("/run/netbird.sock" | "/var/run/netbird.sock")
            ),
            "Do not run this test against the system daemon"
        );
        let client = Client::connect(&socket).await?;
        let before = client.active_profile(Empty {}).await?;
        ensure!(
            before.id == DEFAULT_PROFILE_ID,
            "Expected the disposable daemon's default profile"
        );
        let profile_name = format!("waft-selected-remove-{}", std::process::id());
        let created = client.add_profile(AddProfile { profile_name }).await?;
        client
            .set_config(SetConfig {
                profile_name: created.id.clone(),
                management_url: "https://127.0.0.1:1".into(),
            })
            .await?;
        let selected = client
            .switch_profile(SwitchProfile {
                profile_name: Some(created.id.clone()),
            })
            .await?;
        assert_eq!(selected.id, created.id);
        remove_profile(&client, &created.id).await?;
        assert_eq!(client.active_profile(Empty {}).await?.id, before.id);
        assert_eq!(
            vpn_state(&client.status(Empty {}).await?.status),
            Some(VpnState::Disconnected)
        );
        let (notifier, _notifications) = EntityNotifier::new_pair();
        let backend = Backend::new(socket.clone(), notifier);
        let error = backend.connect_profile(&created.id).await.expect_err("live remove selected profile restores default without connecting");
        assert_eq!(
            error.to_string(),
            "NetBird profile no longer exists or is inaccessible"
        );
        assert!(!backend.operation_pending());
        // Exercise the real CLI lookup as if removal won the race with spawn.
        // --no-browser ensures this offline test never opens a desktop app.
        let output = tokio::time::timeout(
            Duration::from_secs(8),
            sign_in_command(
                &socket,
                &created.id,
                std::env::vars_os().map(|(key, _)| key),
            )
            .arg("--no-browser")
            .stderr(std::process::Stdio::piped())
            .output(),
        )
        .await??;
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("code = NotFound"));

        // If removal happens after the final existence check, the daemon must
        // still reject a targeted Up rather than start another profile.
        let error = client
            .up(Up {
                profile_name: Some(created.id.clone()),
            })
            .await
            .expect_err("live remove selected profile restores default without connecting");
        assert_eq!(error.code(), tonic::Code::NotFound);
        let remaining = client.list_profiles(Empty {}).await?;
        assert!(
            !remaining
                .profiles
                .iter()
                .any(|entry| entry.id == created.id || entry.name == created.id)
        );
        assert_eq!(client.active_profile(Empty {}).await?.id, before.id);
        Ok(())
    }

    #[test]
    fn cancellation_only_targets_the_pending_profile() {
        let (cancel, mut canceled) = oneshot::channel();
        let (notifier, _notifications) = EntityNotifier::new_pair();
        let backend = Backend {
            socket: PathBuf::from("/run/netbird.sock"),
            snapshot: watch::Sender::new(Snapshot::default()),
            notifier,
            actions: Arc::new(Mutex::new(())),
            refresh_lock: Mutex::new(()),
            status_restricted: std::sync::atomic::AtomicBool::new(false),
            pending: std::sync::Mutex::new(Some(PendingConnect {
                id: "pending".to_owned(),
                phase: ConnectPhase::SignIn(cancel),
            })),
        };
        assert!(!backend.cancel_sign_in("other").expect("cancellation only targets the pending profile"));
        assert!(matches!(
            canceled.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(backend.cancel_sign_in("pending").expect("cancellation only targets the pending profile"));
        assert_eq!(canceled.try_recv(), Ok(()));
        assert!(backend.cancel_sign_in("pending").expect("cancellation only targets the pending profile"));
        assert!(backend.finish_sign_in(true).is_none());
        assert!(!backend.cancel_sign_in("pending").expect("cancellation only targets the pending profile"));

        let (cancel, canceled) = oneshot::channel();
        drop(canceled);
        backend.pending.lock().expect("cancellation only targets the pending profile").as_mut().expect("cancellation only targets the pending profile").phase = ConnectPhase::SignIn(cancel);
        assert!(backend.cancel_sign_in("pending").expect("cancellation only targets the pending profile"));
        assert!(backend.finish_sign_in(true).is_none());

        let (cancel, _canceled) = oneshot::channel();
        backend.pending.lock().expect("cancellation only targets the pending profile").as_mut().expect("cancellation only targets the pending profile").phase = ConnectPhase::SignIn(cancel);
        assert_eq!(
            backend.displayed_snapshot().sign_in_profile.as_deref(),
            Some("pending")
        );
        assert!(backend.finish_sign_in(false).is_none());
        assert!(!backend.cancel_sign_in("pending").expect("cancellation only targets the pending profile"));
        let snapshot = backend.displayed_snapshot();
        assert_eq!(snapshot.connecting_profile.as_deref(), Some("pending"));
        assert!(snapshot.sign_in_profile.is_none());

        let (cancel, _canceled) = oneshot::channel();
        backend.pending.lock().expect("cancellation only targets the pending profile").as_mut().expect("cancellation only targets the pending profile").phase = ConnectPhase::SignIn(cancel);
        assert_eq!(backend.finish_sign_in(true).as_deref(), Some("pending"));
        assert!(!backend.cancel_sign_in("pending").expect("cancellation only targets the pending profile"));
        let snapshot = backend.displayed_snapshot();
        assert_eq!(snapshot.connecting_profile.as_deref(), Some("pending"));
        assert!(snapshot.sign_in_profile.is_none());
    }

    #[tokio::test]
    async fn sign_in_supervisor_cancels_and_reaps_only_its_child() -> Result<()> {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()?;
        let pid = child.id().context("Child did not start")?;
        let (cancel, canceled) = oneshot::channel();
        cancel.send(()).expect("Receiver should be live");
        assert!(
            tokio::time::timeout(
                Duration::from_secs(5),
                wait_for_sign_in(child, canceled, SIGN_IN_TIMEOUT)
            )
            .await?
                == SignInOutcome::Canceled
        );
        assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
        Ok(())
    }

    #[tokio::test]
    async fn sign_in_supervisor_reaps_abandoned_login_at_deadline() -> Result<()> {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()?;
        let pid = child.id().context("Child did not start")?;
        let (_cancel, canceled) = oneshot::channel();
        let completed = tokio::time::timeout(
            Duration::from_secs(5),
            wait_for_sign_in(child, canceled, Duration::ZERO),
        )
        .await?;
        assert_eq!(completed, SignInOutcome::TimedOut);
        assert!(completed.failure().is_some());
        assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
        Ok(())
    }

    #[tokio::test]
    async fn sign_in_supervisor_requires_successful_exit() -> Result<()> {
        for (code, expected) in [
            ("0", SignInOutcome::Authenticated),
            ("9", SignInOutcome::Failed),
        ] {
            let child = tokio::process::Command::new("sh")
                .args(["-c", "exit \"$1\"", "sh", code])
                .kill_on_drop(true)
                .spawn()?;
            let (_cancel, canceled) = oneshot::channel();
            assert_eq!(
                wait_for_sign_in(child, canceled, SIGN_IN_TIMEOUT).await,
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn sign_in_command_ignores_netbird_flag_environment() {
        let command = sign_in_command(
            std::path::Path::new("/run/netbird.sock"),
            "stable-id",
            [
                "NB_SETUP_KEY",
                "WT_SETUP_KEY_FILE",
                "NB_FOREGROUND_MODE",
                "WAYLAND_DISPLAY",
                "DBUS_SESSION_BUS_ADDRESS",
            ]
            .map(Into::into),
        );
        let command = command.as_std();
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "--daemon-addr",
                "unix:///run/netbird.sock",
                "login",
                "--profile",
                "stable-id"
            ]
        );
        let removed = command
            .get_envs()
            .filter_map(|(key, value)| value.is_none().then_some(key))
            .collect::<Vec<_>>();
        assert_eq!(
            removed,
            ["NB_FOREGROUND_MODE", "NB_SETUP_KEY", "WT_SETUP_KEY_FILE"]
        );
    }

    #[test]
    fn input_validation_rejects_non_server_urls_and_blank_names() {
        assert!(profile_name(Some(&serde_json::json!("  "))).is_err());
        assert!(management_url(Some(&serde_json::json!("file:///var/run/netbird.sock"))).is_err());
        assert!(
            management_url(Some(&serde_json::json!(
                "https://username:secret@host.test"
            )))
            .is_err()
        );
        assert_eq!(
            management_url(Some(&serde_json::json!("https://host.test:8443")))
                .expect("input validation rejects non server urls and blank names")
                .as_deref(),
            Some("https://host.test:8443")
        );
    }
}
