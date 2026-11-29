//! The providers that run computers, behind one interface.
//!
//! A provider knows how to create a box, wake it, put it to sleep, destroy it and run a program in
//! it. Everything else (when to wake, what an agent may run, auto-sleep) lives in
//! [`super::Computers`], so a new provider only adds a variant here and a module beside `docker`.
//!
//! Some providers act for a space: boat.dev uses the space's boat account, so [`Providers::get`]
//! takes the space's [`Credentials`].

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use utoipa::ToSchema;

use super::boat::oauth::OAuth;
use super::boat::{Boat, Session};
use super::docker::Docker;
use crate::config::ComputerArgs;

/// Which provider runs a computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComputerProviderKind {
    /// A container on the server's Docker engine.
    Docker,
    /// A boat.dev sandbox, a virtual machine on the owner's boat account.
    Boat,
}

impl ComputerProviderKind {
    pub const ALL: [Self; 2] = [Self::Docker, Self::Boat];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Boat => "boat",
        }
    }

    /// How people see a computer's screen on this provider.
    #[must_use]
    pub const fn screen(self) -> ScreenKind {
        match self {
            Self::Docker => ScreenKind::Vnc,
            Self::Boat => ScreenKind::Embed,
        }
    }

    /// The secret that holds the person's API key, for providers that run on their own account.
    #[must_use]
    pub const fn key_secret(self) -> Option<&'static str> {
        match self {
            Self::Docker => None,
            Self::Boat => Some(super::boat::API_KEY_SECRET),
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// How the web app shows a computer's screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScreenKind {
    /// VNC over `GET /api/v1/agents/{id}/computer/screen`, on desktop images only.
    Vnc,
    /// The provider's own viewer, at a short-lived URL from `POST /api/v1/agents/{id}/computer/desktop`.
    Embed,
}

/// Whether a provider runs on the space's own account, and how the space connected it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Connection {
    /// The provider runs on the server and needs no account.
    NotNeeded,
    /// The provider runs on the space's own account and it is not connected.
    Missing,
    /// Connected with an API key.
    ApiKey,
    /// Connected by signing in to the provider (OAuth).
    SignedIn,
}

/// What a space brings to providers that act on its own account.
#[derive(Debug, Clone, Default)]
pub struct Credentials {
    pub(crate) boat: Option<BoatAccount>,
}

/// How Tuttofare reaches a space's boat account.
#[derive(Debug, Clone)]
pub(crate) enum BoatAccount {
    /// Its `BOAT_API_KEY` secret.
    ApiKey(String),
    /// Its boat sign-in, whose token is renewed as it is used.
    SignedIn { oauth: OAuth, space_id: String },
}

/// What a provider reports about a box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxState {
    /// The provider has no such box (never created, or removed behind Tuttofare's back).
    Missing,
    Asleep,
    Awake,
}

/// How to make a box.
#[derive(Debug, Clone)]
pub struct BoxSpec {
    pub computer_id: String,
    pub agent_id: String,
    pub image: String,
}

/// A program's output, each stream cut to its last [`ExecRequest::output_limit`] bytes.
#[derive(Debug, Clone, Default)]
pub struct ExecOutput {
    /// `None` when the program was killed by a signal or the provider could not tell.
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// True when either stream lost its beginning to the limit.
    pub truncated: bool,
    /// True when the provider stopped waiting at the deadline.
    pub timed_out: bool,
}

#[derive(Debug, Clone)]
pub struct ExecRequest {
    pub argv: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Duration,
    pub output_limit: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("{0} is not available: {1}")]
    Unavailable(&'static str, String),
    #[error("{0}")]
    Failed(String),
}

/// A program in a box with its standard input and output connected, such as the screen's VNC
/// stream. The program ends when this is dropped.
pub struct Attached {
    pub input: Box<dyn AsyncWrite + Send + Unpin>,
    pub output: Box<dyn AsyncRead + Send + Unpin>,
    /// Whatever keeps the program running; dropping it stops the program.
    pub guard: Box<dyn std::any::Any + Send>,
}

impl std::fmt::Debug for Attached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attached").finish_non_exhaustive()
    }
}

/// Whether a provider can be used right now, for the person choosing one.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ComputerProviderInfo {
    pub kind: ComputerProviderKind,
    pub name: String,
    /// The image new computers use when none is given.
    pub default_image: String,
    /// What the image field means on this provider, for the person choosing one.
    pub image_hint: String,
    pub screen: ScreenKind,
    pub connection: Connection,
    /// Whether the space can connect its account by signing in to the provider, besides with an
    /// API key.
    pub sign_in: bool,
    /// True for the provider the person's new computers use.
    pub default: bool,
    pub available: bool,
    /// Why the provider is not available, or its version when it is.
    pub detail: Option<String>,
}

/// Every configured provider.
#[derive(Debug, Clone)]
pub struct Providers {
    docker: Docker,
    boat: Boat,
    boat_client: Option<super::boat::oauth::Client>,
}

impl Providers {
    #[must_use]
    pub fn new(args: &ComputerArgs) -> Self {
        let boat_client = args.boat_client();
        Self {
            docker: Docker::new(args.docker_bin.clone(), args.docker_image.clone()),
            boat: Boat::new(&args.boat_api_url, boat_client.is_some()),
            boat_client,
        }
    }

    /// The boat OAuth app sign-ins use, when the server has one.
    pub(crate) const fn boat_client(&self) -> Option<&super::boat::oauth::Client> {
        self.boat_client.as_ref()
    }

    pub(crate) const fn get<'a>(
        &'a self,
        kind: ComputerProviderKind,
        credentials: &'a Credentials,
    ) -> Provider<'a> {
        match kind {
            ComputerProviderKind::Docker => Provider::Docker(&self.docker),
            ComputerProviderKind::Boat => {
                Provider::Boat(self.boat.session(credentials.boat.as_ref()))
            }
        }
    }

    /// Every provider, as the person with `credentials` would use it.
    pub async fn list(&self, credentials: &Credentials) -> Vec<ComputerProviderInfo> {
        let mut infos = Vec::new();
        for kind in ComputerProviderKind::ALL {
            infos.push(self.get(kind, credentials).info().await);
        }
        infos
    }
}

/// One provider. An enum rather than a trait object: each provider's methods are `async`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Provider<'a> {
    Docker(&'a Docker),
    Boat(Session<'a>),
}

impl<'a> Provider<'a> {
    pub(crate) fn default_image(self) -> &'a str {
        match self {
            Self::Docker(docker) => docker.default_image(),
            Self::Boat(_) => super::boat::BASE_IMAGE,
        }
    }

    pub(crate) async fn info(self) -> ComputerProviderInfo {
        match self {
            Self::Docker(docker) => docker.info().await,
            Self::Boat(boat) => boat.info().await,
        }
    }

    /// Gets what a box of `image` needs ready ahead of its first wake, such as building the
    /// desktop image.
    pub(crate) async fn prepare(self, image: &str) -> Result<(), ProviderError> {
        match self {
            Self::Docker(docker) => docker.prepare(image).await.map(drop),
            Self::Boat(_) => Ok(()),
        }
    }

    /// The handle the provider will know the box by, when it is known before the box is made.
    pub(crate) fn reference(self, spec: &BoxSpec) -> Option<String> {
        match self {
            Self::Docker(_) => Some(Docker::container_name(&spec.computer_id)),
            Self::Boat(_) => None,
        }
    }

    pub(crate) async fn state(self, reference: &str) -> Result<BoxState, ProviderError> {
        match self {
            Self::Docker(docker) => docker.state(reference).await,
            Self::Boat(boat) => boat.state(reference).await,
        }
    }

    pub(crate) async fn create(self, spec: &BoxSpec) -> Result<String, ProviderError> {
        match self {
            Self::Docker(docker) => docker.create(spec).await,
            Self::Boat(boat) => boat.create(spec).await,
        }
    }

    pub(crate) async fn wake(self, reference: &str) -> Result<(), ProviderError> {
        match self {
            Self::Docker(docker) => docker.start(reference).await,
            Self::Boat(boat) => boat.wake(reference).await,
        }
    }

    pub(crate) async fn sleep(self, reference: &str) -> Result<(), ProviderError> {
        match self {
            Self::Docker(docker) => docker.stop(reference).await,
            Self::Boat(boat) => boat.stop(reference).await,
        }
    }

    /// Removes the box and its disk. A box that is already gone is not an error.
    pub(crate) async fn destroy(self, reference: &str) -> Result<(), ProviderError> {
        match self {
            Self::Docker(docker) => docker.remove(reference).await,
            Self::Boat(boat) => boat.remove(reference).await,
        }
    }

    pub(crate) fn attach(
        self,
        reference: &str,
        argv: &[String],
    ) -> Result<Attached, ProviderError> {
        match self {
            Self::Docker(docker) => docker.attach(reference, argv),
            Self::Boat(_) => Err(ProviderError::Failed(
                "boat computers show their screen through boat's own viewer".into(),
            )),
        }
    }

    /// A short-lived URL of the provider's own screen viewer, for [`ScreenKind::Embed`].
    pub(crate) async fn desktop_url(self, reference: &str) -> Result<String, ProviderError> {
        match self {
            Self::Docker(_) => Err(ProviderError::Failed(
                "Docker computers show their screen over VNC".into(),
            )),
            Self::Boat(boat) => boat.desktop_url(reference).await,
        }
    }

    pub(crate) async fn exec(
        self,
        reference: &str,
        request: ExecRequest,
    ) -> Result<ExecOutput, ProviderError> {
        match self {
            Self::Docker(docker) => docker.exec(reference, request).await,
            Self::Boat(boat) => boat.exec(reference, request).await,
        }
    }
}
