//! Local NetBird daemon API. Field numbers and RPC names match NetBird v0.85.1
//! `client/proto/daemon.proto`. Decode only fields Waft needs (in particular,
//! never decode/store peer details, preshared keys, or login tokens).

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use prost::Message;
use tonic::client::Grpc;
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::{Channel, Endpoint};
use tonic::{Request, Status, Streaming};
use tonic_prost::ProstCodec;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub(crate) struct Client(Channel);

impl Client {
    pub(crate) async fn connect(path: &Path) -> Result<Self> {
        let address = format!("unix://{}", path.display());
        let endpoint = Endpoint::from_shared(address)?.connect_timeout(REQUEST_TIMEOUT);
        let channel = tokio::time::timeout(REQUEST_TIMEOUT, endpoint.connect())
            .await
            .context("Timed out connecting to the NetBird daemon")??;
        Ok(Self(channel))
    }

    async fn unary<I, O>(&self, path: &'static str, input: I) -> Result<O, Status>
    where
        I: Message + Send + Sync + 'static,
        O: Message + Default + Send + Sync + 'static,
    {
        self.request(
            path,
            input,
            REQUEST_TIMEOUT,
            |mut client, request, path| async move {
                client.unary(request, path, ProstCodec::default()).await
            },
        )
        .await
    }

    async fn stream<O>(&self, path: &'static str) -> Result<Streaming<O>, Status>
    where
        O: Message + Default + Send + Sync + 'static,
    {
        self.request(
            path,
            Empty {},
            REQUEST_TIMEOUT,
            |mut client, request, path| async move {
                client
                    .server_streaming(request, path, ProstCodec::default())
                    .await
            },
        )
        .await
    }

    async fn request<I, O, F, Fut>(
        &self,
        path: &'static str,
        input: I,
        timeout: Duration,
        call: F,
    ) -> Result<O, Status>
    where
        F: FnOnce(Grpc<Channel>, Request<I>, PathAndQuery) -> Fut,
        Fut: Future<Output = Result<tonic::Response<O>, Status>>,
    {
        tokio::time::timeout(timeout, async {
            let mut client = Grpc::new(self.0.clone());
            client
                .ready()
                .await
                .map_err(|error| Status::unavailable(error.to_string()))?;
            let response =
                call(client, Request::new(input), PathAndQuery::from_static(path)).await?;
            Ok(response.into_inner())
        })
        .await
        .map_err(|_| Status::deadline_exceeded(format!("NetBird {path} timed out")))?
    }
}

macro_rules! rpc {
    ($method:ident, $name:literal, $request:ty, $response:ty) => {
        pub(crate) async fn $method(&self, input: $request) -> Result<$response, Status> {
            self.unary(concat!("/daemon.DaemonService/", $name), input)
                .await
        }
    };
}

impl Client {
    rpc!(list_profiles, "ListProfiles", Empty, Profiles);
    rpc!(active_profile, "GetActiveProfile", Empty, ActiveProfile);
    rpc!(status, "Status", Empty, DaemonStatus);
    rpc!(get_config, "GetConfig", GetConfig, ProfileConfig);
    rpc!(features, "GetFeatures", Empty, Features);
    rpc!(set_config, "SetConfig", SetConfig, Empty);
    rpc!(add_profile, "AddProfile", AddProfile, AddedProfile);
    rpc!(rename_profile, "RenameProfile", RenameProfile, Empty);
    rpc!(
        switch_profile,
        "SwitchProfile",
        SwitchProfile,
        SwitchedProfile
    );
    pub(crate) async fn remove_profile(&self, input: RemoveProfile) -> Result<Empty, Status> {
        // The daemon may contact the management server before removing the local
        // profile, even when the profile has never connected.
        let id = input.profile_name.clone();
        let result: Result<RemovedProfile, Status> = self
            .request(
                "/daemon.DaemonService/RemoveProfile",
                input,
                Duration::from_secs(28),
                |mut client, mut request, path| async move {
                    request.set_timeout(Duration::from_secs(25));
                    client.unary(request, path, ProstCodec::default()).await
                },
            )
            .await;
        if result.as_ref().is_err_and(|error| {
            matches!(
                error.code(),
                tonic::Code::Cancelled | tonic::Code::DeadlineExceeded
            ) || (error.code() == tonic::Code::Unknown
                && std::error::Error::source(error).is_some())
        }) {
            // NetBird can finish local removal after its best-effort remote
            // deregistration is cancelled. Only report success if verified.
            let profiles = self.list_profiles(Empty {}).await?;
            if profiles.profiles.iter().all(|profile| profile.id != id) {
                return Ok(Empty {});
            }
        }
        let removed = result?;
        if removed.id != id {
            return Err(Status::failed_precondition(
                "NetBird did not confirm removal of the requested profile ID",
            ));
        }
        Ok(Empty {})
    }
    pub(crate) async fn up(&self, input: Up) -> Result<Empty, Status> {
        // NetBird v0.85.1 waits up to 50 seconds for the tunnel to start.
        self.request(
            "/daemon.DaemonService/Up",
            input,
            Duration::from_secs(55),
            |mut client, request, path| async move {
                client.unary(request, path, ProstCodec::default()).await
            },
        )
        .await
    }

    pub(crate) async fn down(&self, input: Empty) -> Result<Empty, Status> {
        // The daemon may wait up to five seconds for its connection loop to stop.
        self.request(
            "/daemon.DaemonService/Down",
            input,
            Duration::from_secs(8),
            |mut client, request, path| async move {
                client.unary(request, path, ProstCodec::default()).await
            },
        )
        .await
    }

    pub(crate) async fn status_stream(&self) -> Result<Streaming<DaemonStatus>, Status> {
        self.stream("/daemon.DaemonService/SubscribeStatus").await
    }

    pub(crate) async fn event_stream(&self) -> Result<Streaming<SystemEvent>, Status> {
        self.stream("/daemon.DaemonService/SubscribeEvents").await
    }
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct Empty {}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct SwitchProfile {
    #[prost(string, optional, tag = "1")]
    pub profile_name: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct Up {
    #[prost(string, optional, tag = "1")]
    pub profile_name: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct SwitchedProfile {
    #[prost(string, tag = "1")]
    pub id: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct Profiles {
    #[prost(message, repeated, tag = "1")]
    pub profiles: Vec<Profile>,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct Profile {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "3")]
    pub id: String,
    #[prost(string, repeated, tag = "4")]
    pub owners: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct ActiveProfile {
    #[prost(string, tag = "3")]
    pub id: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct DaemonStatus {
    #[prost(string, tag = "1")]
    pub status: String,
    #[prost(message, optional, tag = "6")]
    pub running_config: Option<RunningConfig>,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct RunningConfig {
    #[prost(string, tag = "1")]
    pub interface_name: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct GetConfig {
    #[prost(string, tag = "1")]
    pub profile_name: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct ProfileConfig {
    #[prost(string, tag = "1")]
    pub management_url: String,
    #[prost(string, tag = "6")]
    pub interface_name: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct Features {
    #[prost(bool, tag = "1")]
    pub disable_profiles: bool,
    #[prost(bool, tag = "2")]
    pub disable_update_settings: bool,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct SetConfig {
    #[prost(string, tag = "2")]
    pub profile_name: String,
    #[prost(string, tag = "3")]
    pub management_url: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct AddProfile {
    #[prost(string, tag = "2")]
    pub profile_name: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct AddedProfile {
    #[prost(string, tag = "1")]
    pub id: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct RenameProfile {
    #[prost(string, tag = "2")]
    pub handle: String,
    #[prost(string, tag = "3")]
    pub new_profile_name: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct RemoveProfile {
    #[prost(string, tag = "2")]
    pub profile_name: String,
}

#[derive(Clone, PartialEq, Message)]
struct RemovedProfile {
    #[prost(string, tag = "1")]
    id: String,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct SystemEvent {
    #[prost(map = "string, string", tag = "7")]
    pub metadata: std::collections::HashMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_config_targets_the_immutable_profile_in_the_request() {
        let encoded = SetConfig {
            profile_name: "id".into(),
            management_url: "https://example.test".into(),
        }
        .encode_to_vec();
        assert_eq!(&encoded[..5], b"\x12\x02id\x1a");
    }

    #[tokio::test]
    #[ignore = "requires a live NetBird daemon on the local socket; reads only"]
    async fn live_netbird_profile_rpc() -> Result<()> {
        let client = Client::connect(Path::new("/run/netbird.sock")).await?;
        let profiles = client.list_profiles(Empty {}).await?;
        assert!(
            profiles
                .profiles
                .iter()
                .all(|profile| !profile.id.is_empty())
        );
        client.active_profile(Empty {}).await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "creates and removes two disposable profiles on the local NetBird daemon"]
    async fn live_inactive_profile_crud() -> Result<()> {
        let client = Client::connect(Path::new("/run/netbird.sock")).await?;
        let active = client.active_profile(Empty {}).await?.id;
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let mut created = Vec::new();
        let result: Result<()> = async {
            for label in ["reference", "edited"] {
                let profile_name = format!("waft-{label}-{unique:x}");
                let profile = client.add_profile(AddProfile { profile_name }).await?;
                anyhow::ensure!(!profile.id.is_empty(), "AddProfile did not return an ID");
                created.push(profile.id);
            }
            let get = |id: &str| {
                client.get_config(GetConfig {
                    profile_name: id.to_owned(),
                })
            };
            let reference = get(&created[0]).await?;
            let edited = &created[1];
            let url = "https://waft-test.invalid:8443";
            client
                .set_config(SetConfig {
                    profile_name: edited.clone(),
                    management_url: url.into(),
                })
                .await?;
            anyhow::ensure!(
                get(edited).await?.management_url.trim_end_matches('/') == url,
                "inactive profile did not retain its URL"
            );
            anyhow::ensure!(
                get(&created[0]).await? == reference,
                "another profile's configuration changed"
            );
            let renamed = format!("waft-renamed-{unique:x}");
            client
                .rename_profile(RenameProfile {
                    handle: edited.clone(),
                    new_profile_name: renamed.clone(),
                })
                .await?;
            let profiles = client.list_profiles(Empty {}).await?;
            anyhow::ensure!(
                profiles
                    .profiles
                    .iter()
                    .any(|profile| profile.id == *edited && profile.name == renamed),
                "rename did not preserve the ID"
            );
            anyhow::ensure!(
                client.active_profile(Empty {}).await?.id == active,
                "CRUD switched the selected profile"
            );
            Ok(())
        }
        .await;
        let mut cleanup_errors = Vec::new();
        for id in &created {
            if let Err(error) = client
                .remove_profile(RemoveProfile {
                    profile_name: id.clone(),
                })
                .await
            {
                cleanup_errors.push(format!("{id}: {error}"));
            }
        }
        anyhow::ensure!(
            cleanup_errors.is_empty(),
            "cleanup failed: {cleanup_errors:?}; test result: {result:?}"
        );
        let profiles = client.list_profiles(Empty {}).await?;
        anyhow::ensure!(
            !profiles
                .profiles
                .iter()
                .any(|profile| created.contains(&profile.id)),
            "a disposable profile survived removal"
        );
        result
    }
}
