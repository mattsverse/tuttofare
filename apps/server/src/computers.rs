//! Computers: a Linux box an agent can use, run by a provider (see [`provider`]).
//!
//! An agent has at most one computer. It is created asleep and costs nothing until first used:
//! running a command wakes it (creating the box on the provider first, when needed), and a
//! background sweep puts it back to sleep after `auto_sleep_minutes` without use. Sleeping keeps
//! the box's files. The agent reaches it through the `computer_*` tools (`computer.ts`), which the
//! supervisor answers with [`Computers::run`], [`Computers::read_file`] and
//! [`Computers::write_file`].
//!
//! Computers on a desktop image also have a screen: [`Computers::screen`] connects to the box's VNC
//! server, which the web app shows over a WebSocket (`routes.rs`). Providers with a viewer of their
//! own (boat.dev) give a short-lived URL to it instead ([`Computers::desktop_url`]). One person at
//! a time can take control of a screen ([`control`]); the agent can ask for one.

mod boat;
pub mod control;
mod docker;
pub mod provider;
mod rfb;
mod routes;
mod teach;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use boat::API_KEY_SECRET as BOAT_API_KEY_SECRET;
pub use boat::oauth::{
    CALLBACK_PATH as BOAT_CALLBACK_PATH, Callback as BoatCallback, Client as BoatClient,
    TOKENS_SECRET as BOAT_TOKENS_SECRET,
};
pub use control::{
    ComputerControl, ControlChange, Controls, TakeoverOutcome, TeachRefused, TeachSession,
};
pub use provider::{
    Attached, ComputerProviderInfo, ComputerProviderKind, Connection, Credentials, Providers,
    ScreenKind,
};
pub use routes::router;

use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::secrets::{self, Cipher};
use crate::time::now_millis;
use boat::oauth::OAuth;
use provider::{BoatAccount, BoxSpec, BoxState, ExecOutput, ExecRequest, Provider, ProviderError};

/// The pi extension with the agent's computer tools. Written to the extensions of agents that
/// have a computer.
pub const EXTENSION: &str = include_str!("computers/computer.ts");
/// The pi extension with the screen and browser tools. Written to the extensions of agents whose
/// computer has a screen.
pub const SCREEN_EXTENSION: &str = include_str!("computers/screen.ts");
/// The pi extension with `request_takeover`. Written to the extensions of agents a person made
/// whose computer has a screen.
pub const TAKEOVER_EXTENSION: &str = include_str!("computers/takeover.ts");
/// The pi extension with `propose_skill`, for agents a person can teach on their screen.
pub const TEACH_EXTENSION: &str = include_str!("computers/teach.ts");

pub const DEFAULT_AUTO_SLEEP_MINUTES: i64 = 15;
const MAX_AUTO_SLEEP_MINUTES: i64 = 7 * 24 * 60;
const SWEEP_EVERY: Duration = Duration::from_secs(30);
pub const DEFAULT_RUN_TIMEOUT_SECS: u64 = 120;
pub const MAX_RUN_TIMEOUT_SECS: u64 = 30 * 60;
const MAX_COMMAND: usize = 64 * 1024;
/// Each output stream keeps its last this many bytes.
const OUTPUT_LIMIT: usize = 64 * 1024;
pub const MAX_READ: usize = 256 * 1024;
pub const MAX_WRITE: usize = 1024 * 1024;
const FILE_TIMEOUT: Duration = Duration::from_secs(60);
/// The program in a desktop box that connects its standard input and output to the VNC server.
const SCREEN_COMMAND: &str = "tuttofare-screen";
/// The program in a desktop box that acts on the screen and its browser for the agent.
const DRIVE_COMMAND: &str = "tuttofare-drive";
/// Opening a page or starting the browser can take a while.
const DRIVE_TIMEOUT: Duration = Duration::from_secs(90);
/// Screenshots come back as base64 in the answer.
const DRIVE_OUTPUT_LIMIT: usize = 8 * 1024 * 1024;
/// The most a stopped Teach recording may print: its log and up to 30 frames.
const TEACH_OUTPUT_LIMIT: usize = 32 * 1024 * 1024;

/// Runs `$2` with bash (or sh) under coreutils `timeout` of `$1` seconds, when the box has them.
const RUN_SCRIPT: &str = r#"shell=sh
if command -v bash >/dev/null 2>&1; then shell=bash; fi
if command -v timeout >/dev/null 2>&1; then exec timeout -k 5 "$1" "$shell" -c "$2"; fi
exec "$shell" -c "$2""#;
const READ_SCRIPT: &str = r#"head -c "$1" -- "$2""#;
const WRITE_SCRIPT: &str = r#"mkdir -p -- "$(dirname -- "$1")" && cat > "$1""#;
/// Prints the directory `$1` as a base64 tar archive, or exits 3 when there is none. A temporary
/// file rather than a pipe, so a failing `tar` fails the script.
const ARCHIVE_SCRIPT: &str = r#"[ -d "$1" ] || exit 3
archive=$(mktemp) || exit 1
COPYFILE_DISABLE=1 tar -cf "$archive" "$1" && base64 < "$archive"
status=$?
rm -f "$archive"
exit $status"#;
/// Packing a directory of up to [`Computers::archive`]'s limit.
const ARCHIVE_TIMEOUT: Duration = Duration::from_mins(5);

/// Whether the box is running. A sleeping box keeps its files and wakes on use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComputerState {
    Asleep,
    Awake,
}

impl ComputerState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Asleep => "asleep",
            Self::Awake => "awake",
        }
    }
}

/// An agent's computer.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Computer {
    pub id: String,
    pub agent_id: String,
    pub provider: ComputerProviderKind,
    /// What the box starts from. For Docker, an image such as `ubuntu:24.04`; for boat, `ubuntu`
    /// or a saved snapshot.
    pub image: String,
    /// How the web app shows the screen.
    pub screen: ScreenKind,
    pub state: ComputerState,
    /// Minutes without use before the box goes to sleep. 0 keeps it awake.
    pub auto_sleep_minutes: i64,
    /// When the agent last used the box, in epoch milliseconds.
    pub last_active_at: Option<i64>,
    /// Why the last wake or sleep failed. Cleared by the next one that works.
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct ComputerRow {
    id: String,
    agent_id: String,
    provider: String,
    image: String,
    provider_ref: Option<String>,
    state: String,
    auto_sleep_minutes: i64,
    last_active_at: Option<i64>,
    last_error: Option<String>,
    created_at: i64,
    updated_at: i64,
}

macro_rules! columns {
    () => {
        "id, agent_id, provider, image, provider_ref, state, auto_sleep_minutes, last_active_at, \
         last_error, created_at, updated_at"
    };
}

impl ComputerRow {
    fn kind(&self) -> ApiResult<ComputerProviderKind> {
        ComputerProviderKind::parse(&self.provider).ok_or_else(|| {
            ApiError::Unavailable(
                "unknown_computer_provider",
                format!(
                    "This server has no {} provider. Delete the computer and make a new one.",
                    self.provider
                ),
            )
        })
    }

    fn spec(&self) -> BoxSpec {
        BoxSpec {
            computer_id: self.id.clone(),
            agent_id: self.agent_id.clone(),
            image: self.image.clone(),
        }
    }

    fn view(self) -> ApiResult<Computer> {
        let provider = self.kind()?;
        Ok(Computer {
            provider,
            screen: provider.screen(),
            state: if self.state == "awake" {
                ComputerState::Awake
            } else {
                ComputerState::Asleep
            },
            id: self.id,
            agent_id: self.agent_id,
            image: self.image,
            auto_sleep_minutes: self.auto_sleep_minutes,
            last_active_at: self.last_active_at,
            last_error: self.last_error,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

/// What a command printed and how it ended.
#[derive(Debug, Clone, Serialize)]
pub struct RunOutput {
    /// `None` when the command was killed.
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// True when the command ran past its timeout and was stopped.
    pub timed_out: bool,
    /// True when an output stream was longer than 64 KiB; only its end is kept.
    pub truncated: bool,
}

/// A text file read from the box.
#[derive(Debug, Clone, Serialize)]
pub struct FileContent {
    pub content: String,
    /// True when the file is longer than [`MAX_READ`] bytes; only its start is kept.
    pub truncated: bool,
}

/// An open connection to a box's screen. The box stays awake until it is dropped.
pub struct Screen {
    pub attached: Attached,
    computers: Computers,
    computer_id: String,
    _busy: Busy,
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screen")
            .field("computer_id", &self.computer_id)
            .finish_non_exhaustive()
    }
}

impl Screen {
    /// Closes the connection. Watching counts as use, so the idle timer starts over now.
    pub async fn close(self) {
        if let Err(error) = self.computers.touch(&self.computer_id).await {
            tracing::debug!(%error, "could not record the computer's last use");
        }
    }
}

/// Serializes lifecycle changes of one box, and counts the commands running in it so the sweep
/// does not put it to sleep under them.
#[derive(Default)]
struct Slot {
    lifecycle: tokio::sync::Mutex<()>,
    running: AtomicUsize,
    /// Held by the agent's screen action that has its turn.
    screen: Arc<tokio::sync::Mutex<()>>,
    /// Held while a Teach session's state changes together in the box and here (a pause).
    teach: Arc<tokio::sync::Mutex<()>>,
}

/// The turn of one screen action on a computer; the next waits until it is dropped.
pub struct ScreenTurn {
    _turn: tokio::sync::OwnedMutexGuard<()>,
}

impl std::fmt::Debug for ScreenTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenTurn").finish_non_exhaustive()
    }
}

/// Marks a command as running in a box until dropped.
struct Busy(Arc<Slot>);

impl Busy {
    fn enter(slot: Arc<Slot>) -> Self {
        slot.running.fetch_add(1, Ordering::SeqCst);
        Self(slot)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub struct Computers {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Computers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Computers").finish_non_exhaustive()
    }
}

struct Inner {
    db: Db,
    cipher: Cipher,
    providers: Providers,
    boat_oauth: OAuth,
    /// By computer id.
    slots: Mutex<HashMap<String, Arc<Slot>>>,
    controls: Controls,
}

/// The settings a new computer starts with, already validated.
#[derive(Debug, Clone)]
pub struct NewComputer {
    pub provider: ComputerProviderKind,
    /// `None` uses the provider's default image.
    pub image: Option<String>,
    pub auto_sleep_minutes: i64,
}

impl Computers {
    #[must_use]
    pub fn new(db: Db, cipher: Cipher, providers: Providers) -> Self {
        let boat_oauth = OAuth::new(db.clone(), cipher.clone(), providers.boat_client().cloned());
        Self {
            inner: Arc::new(Inner {
                db,
                cipher,
                providers,
                boat_oauth,
                slots: Mutex::default(),
                controls: Controls::default(),
            }),
        }
    }

    /// Who controls each computer's screen.
    #[must_use]
    pub fn controls(&self) -> &Controls {
        &self.inner.controls
    }

    /// Whether the agent's computer has a screen people can take over: boat.dev's desktop, or
    /// Docker's own desktop image.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn has_screen(&self, agent_id: &str) -> ApiResult<bool> {
        Ok(self
            .row(agent_id)
            .await?
            .is_some_and(|row| match row.kind() {
                Ok(ComputerProviderKind::Boat) => true,
                Ok(ComputerProviderKind::Docker) => row.image == docker::DESKTOP_IMAGE,
                Err(_) => false,
            }))
    }

    /// Whether the agent's computer has the screen tools' helper (`tuttofare-drive`): so far only
    /// Docker's own desktop image ships it.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn has_screen_tools(&self, agent_id: &str) -> ApiResult<bool> {
        Ok(self.row(agent_id).await?.is_some_and(|row| {
            matches!(row.kind(), Ok(ComputerProviderKind::Docker))
                && row.image == docker::DESKTOP_IMAGE
        }))
    }

    /// Every provider and whether `space_id` can use it right now.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn providers(&self, space_id: &str) -> ApiResult<Vec<ComputerProviderInfo>> {
        let credentials = self.credentials(space_id).await?;
        let mut infos = self.inner.providers.list(&credentials).await;
        let chosen: Option<String> =
            sqlx::query_scalar("SELECT computer_provider FROM spaces WHERE id = $1")
                .bind(space_id)
                .fetch_optional(self.inner.db.pool())
                .await?
                .flatten();
        let chosen = chosen.as_deref().and_then(ComputerProviderKind::parse);
        // The space's choice while it works for it, otherwise the first provider that does.
        let default = infos
            .iter()
            .find(|info| Some(info.kind) == chosen && info.available)
            .or_else(|| infos.iter().find(|info| info.available))
            .map(|info| info.kind);
        for info in &mut infos {
            info.default = Some(info.kind) == default;
        }
        Ok(infos)
    }

    /// Makes `kind` the provider of `space_id`'s new computers.
    ///
    /// # Errors
    ///
    /// 400 when the provider does not work for them right now.
    pub async fn set_default_provider(
        &self,
        space_id: &str,
        kind: ComputerProviderKind,
    ) -> ApiResult<Vec<ComputerProviderInfo>> {
        let info = self.provider_info(kind, space_id).await?;
        if !info.available {
            return Err(ApiError::BadRequest(
                "computer_unavailable",
                format!(
                    "{} is not available: {}",
                    info.name,
                    info.detail.unwrap_or_default()
                ),
            ));
        }
        sqlx::query("UPDATE spaces SET computer_provider = $1 WHERE id = $2")
            .bind(kind.as_str())
            .bind(space_id)
            .execute(self.inner.db.pool())
            .await?;
        self.providers(space_id).await
    }

    /// Checks `key` with the provider, then keeps it as `space_id`'s key for that provider, in
    /// place of any sign-in.
    ///
    /// # Errors
    ///
    /// 400 when the provider takes no key or refuses this one.
    pub async fn connect(
        &self,
        space_id: &str,
        kind: ComputerProviderKind,
        key: &str,
    ) -> ApiResult<Vec<ComputerProviderInfo>> {
        key_secret(kind)?;
        let key = key.trim();
        if key.is_empty() || key.len() > 4096 {
            return Err(ApiError::BadRequest(
                "invalid_key",
                "Paste the API key.".into(),
            ));
        }
        let credentials = Credentials {
            boat: Some(BoatAccount::ApiKey(key.to_owned())),
        };
        let info = self.inner.providers.get(kind, &credentials).info().await;
        if !info.available {
            return Err(ApiError::BadRequest(
                "invalid_key",
                format!(
                    "{} did not accept the key: {}",
                    info.name,
                    info.detail.unwrap_or_default()
                ),
            ));
        }
        // boat.dev is the only provider with a key; it replaces any sign-in in the same step.
        self.inner
            .boat_oauth
            .replace_with_key(space_id, key)
            .await?;
        self.providers(space_id).await
    }

    /// Begins signing `space_id` in to the provider; returns the URL to send the browser to. It
    /// comes back to `redirect_uri` ([`BOAT_CALLBACK_PATH`]).
    ///
    /// # Errors
    ///
    /// 400 when the provider or this server does not offer a sign-in, or it cannot start.
    pub async fn start_sign_in(
        &self,
        user_id: &str,
        space_id: &str,
        kind: ComputerProviderKind,
        redirect_uri: String,
    ) -> ApiResult<String> {
        if kind != ComputerProviderKind::Boat || !self.inner.boat_oauth.available() {
            return Err(ApiError::BadRequest(
                "no_sign_in",
                format!(
                    "{} cannot be connected by signing in on this server.",
                    kind.as_str()
                ),
            ));
        }
        self.inner
            .boat_oauth
            .start(user_id, space_id, redirect_uri)
            .await
            .map_err(|message| ApiError::BadRequest("sign_in_failed", message))
    }

    /// Completes a sign-in when the browser comes back; returns the space it was for.
    ///
    /// # Errors
    ///
    /// The space (when known) and a message for the person.
    pub async fn finish_sign_in(
        &self,
        user_id: &str,
        callback: BoatCallback,
    ) -> Result<String, (Option<String>, String)> {
        self.inner.boat_oauth.finish(user_id, callback).await
    }

    /// Forgets how `space_id` connected the provider (key or sign-in). Its computers on it stop
    /// working until it connects again.
    ///
    /// # Errors
    ///
    /// 400 when the provider needs no account.
    pub async fn disconnect(
        &self,
        space_id: &str,
        kind: ComputerProviderKind,
    ) -> ApiResult<Vec<ComputerProviderInfo>> {
        // boat.dev is the only provider with an account; key and sign-in go in one step.
        key_secret(kind)?;
        self.inner.boat_oauth.disconnect(space_id).await?;
        self.providers(space_id).await
    }

    /// The provider `space_id`'s new computers use.
    ///
    /// # Errors
    ///
    /// 503 when no provider works for them.
    pub async fn default_provider(&self, space_id: &str) -> ApiResult<ComputerProviderKind> {
        self.providers(space_id)
            .await?
            .into_iter()
            .find(|info| info.default)
            .map(|info| info.kind)
            .ok_or_else(|| {
                ApiError::Unavailable(
                    "computer_unavailable",
                    "No computer provider is available. Set one up in Settings, Computers.".into(),
                )
            })
    }

    /// One provider and whether `space_id` can use it right now.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn provider_info(
        &self,
        kind: ComputerProviderKind,
        space_id: &str,
    ) -> ApiResult<ComputerProviderInfo> {
        let credentials = self.credentials(space_id).await?;
        Ok(self.inner.providers.get(kind, &credentials).info().await)
    }

    /// What `space_id` brings to providers that act on its own account.
    async fn credentials(&self, space_id: &str) -> ApiResult<Credentials> {
        let key = secrets::local::value(
            &self.inner.db,
            &self.inner.cipher,
            space_id,
            boat::API_KEY_SECRET,
        )
        .await?;
        let boat = match key {
            Some(key) => Some(BoatAccount::ApiKey(key)),
            None if self.inner.boat_oauth.signed_in(space_id).await? => {
                Some(BoatAccount::SignedIn {
                    oauth: self.inner.boat_oauth.clone(),
                    space_id: space_id.to_owned(),
                })
            }
            None => None,
        };
        Ok(Credentials { boat })
    }

    /// The credentials a computer's provider needs: its agent's space's, for providers that use them.
    async fn credentials_for(&self, row: &ComputerRow) -> ApiResult<Credentials> {
        if row.kind()? != ComputerProviderKind::Boat {
            return Ok(Credentials::default());
        }
        let space: Option<String> = sqlx::query_scalar("SELECT space_id FROM agents WHERE id = $1")
            .bind(&row.agent_id)
            .fetch_optional(self.inner.db.pool())
            .await?;
        match space {
            Some(space) => self.credentials(&space).await,
            None => Ok(Credentials::default()),
        }
    }

    /// Whether the agent has a computer.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn has(&self, agent_id: &str) -> ApiResult<bool> {
        Ok(self.row(agent_id).await?.is_some())
    }

    /// The agent's computer, with its state as the provider reports it now. When the provider
    /// cannot be asked, the last state Tuttofare saw.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn get(&self, agent_id: &str) -> ApiResult<Option<Computer>> {
        let Some(row) = self.row(agent_id).await? else {
            return Ok(None);
        };
        let (Ok(kind), Some(reference)) = (row.kind(), row.provider_ref.as_deref()) else {
            return row.view().map(Some);
        };
        let credentials = self.credentials_for(&row).await?;
        match self
            .inner
            .providers
            .get(kind, &credentials)
            .state(reference)
            .await
        {
            Ok(seen) => {
                let state = match seen {
                    BoxState::Awake => ComputerState::Awake,
                    BoxState::Asleep | BoxState::Missing => ComputerState::Asleep,
                };
                if state.as_str() != row.state {
                    self.record(&row.id, state, None).await?;
                }
            }
            Err(error) => tracing::debug!(computer = %row.id, %error, "could not refresh state"),
        }
        self.row(agent_id).await?.map(ComputerRow::view).transpose()
    }

    /// Gives the agent a computer, asleep. The box itself is made on first wake.
    ///
    /// # Errors
    ///
    /// When the agent already has one.
    pub async fn create(&self, agent_id: &str, new: NewComputer) -> ApiResult<Computer> {
        if self.row(agent_id).await?.is_some() {
            return Err(ApiError::Conflict(
                "computer_exists",
                "This agent already has a computer. Delete it first to make another.".into(),
            ));
        }
        let image = match new.image {
            Some(image) => image,
            None => self
                .inner
                .providers
                .get(new.provider, &Credentials::default())
                .default_image()
                .to_owned(),
        };
        let now = now_millis();
        sqlx::query(concat!(
            "INSERT INTO computers (",
            columns!(),
            ") VALUES ($1, $2, $3, $4, NULL, 'asleep', $5, NULL, NULL, $6, $6)"
        ))
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(agent_id)
        .bind(new.provider.as_str())
        .bind(&image)
        .bind(new.auto_sleep_minutes)
        .bind(now)
        .execute(self.inner.db.pool())
        .await?;
        // Building an image can take minutes: start now rather than on the first wake.
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            let credentials = Credentials::default();
            let provider = inner.providers.get(new.provider, &credentials);
            if let Err(error) = provider.prepare(&image).await {
                tracing::warn!(%error, image, "could not prepare a computer image");
            }
        });
        self.require(agent_id).await?.view()
    }

    /// Connects to the box's screen as a VNC (RFB) stream, waking the box first. The box stays
    /// awake while the screen is open.
    ///
    /// # Errors
    ///
    /// When the agent has no computer, its image has no screen, or the provider fails.
    pub async fn screen(&self, agent_id: &str) -> ApiResult<Screen> {
        let row = self.require(agent_id).await?;
        if row.kind()?.screen() != ScreenKind::Vnc {
            return Err(ApiError::Conflict(
                "no_screen",
                "This computer's screen opens in its provider's own viewer.".into(),
            ));
        }
        let busy = Busy::enter(self.slot(&row.id));
        let reference = self.ensure_awake(&row).await?;
        let credentials = self.credentials_for(&row).await?;
        let provider = self.inner.providers.get(row.kind()?, &credentials);
        let check = provider
            .exec(
                &reference,
                ExecRequest {
                    argv: vec![SCREEN_COMMAND.to_owned(), "--check".to_owned()],
                    stdin: None,
                    timeout: FILE_TIMEOUT,
                    output_limit: OUTPUT_LIMIT,
                },
            )
            .await?;
        if check.exit_code != Some(0) {
            return Err(ApiError::Conflict(
                "no_screen",
                "This computer has no screen. Only computers on the tuttofare-desktop image have \
                 one."
                    .into(),
            ));
        }
        let attached = provider.attach(&reference, &[SCREEN_COMMAND.to_owned()])?;
        self.touch(&row.id).await?;
        Ok(Screen {
            attached,
            computers: self.clone(),
            computer_id: row.id,
            _busy: busy,
        })
    }

    /// A short-lived URL of the provider's own screen viewer, waking the box first. Opening the
    /// viewer does not keep the box awake; the web app wakes it again while the viewer is open.
    ///
    /// # Errors
    ///
    /// When the agent has no computer, its provider has no viewer of its own, or the provider
    /// fails.
    pub async fn desktop_url(&self, agent_id: &str) -> ApiResult<String> {
        let row = self.require(agent_id).await?;
        if row.kind()?.screen() != ScreenKind::Embed {
            return Err(ApiError::Conflict(
                "no_desktop_url",
                "This computer's screen is shown over VNC, not at a URL.".into(),
            ));
        }
        let _busy = Busy::enter(self.slot(&row.id));
        let reference = self.ensure_awake(&row).await?;
        let credentials = self.credentials_for(&row).await?;
        let url = self
            .inner
            .providers
            .get(row.kind()?, &credentials)
            .desktop_url(&reference)
            .await
            .map_err(ApiError::from);
        self.touch(&row.id).await?;
        url
    }

    /// Changes how long the box may sit idle before it sleeps.
    ///
    /// # Errors
    ///
    /// When the agent has no computer.
    pub async fn set_auto_sleep(&self, agent_id: &str, minutes: i64) -> ApiResult<Computer> {
        let row = self.require(agent_id).await?;
        sqlx::query("UPDATE computers SET auto_sleep_minutes = $1, updated_at = $2 WHERE id = $3")
            .bind(minutes)
            .bind(now_millis())
            .bind(&row.id)
            .execute(self.inner.db.pool())
            .await?;
        self.require(agent_id).await?.view()
    }

    /// Wakes the box, creating it on the provider first if needed.
    ///
    /// # Errors
    ///
    /// When the agent has no computer or the provider fails.
    pub async fn wake(&self, agent_id: &str) -> ApiResult<Computer> {
        let row = self.require(agent_id).await?;
        self.ensure_awake(&row).await?;
        self.require(agent_id).await?.view()
    }

    /// Puts the box to sleep, stopping whatever runs in it.
    ///
    /// # Errors
    ///
    /// When the agent has no computer or the provider fails.
    pub async fn sleep(&self, agent_id: &str) -> ApiResult<Computer> {
        let row = self.require(agent_id).await?;
        self.put_to_sleep(&row, false).await?;
        self.require(agent_id).await?.view()
    }

    /// The settings another computer like the agent's would start with: its provider, image and
    /// auto-sleep. `None` when the agent has no computer.
    ///
    /// # Errors
    ///
    /// When the database cannot be read or the computer's provider is unknown.
    pub async fn settings(&self, agent_id: &str) -> ApiResult<Option<NewComputer>> {
        let Some(row) = self.row(agent_id).await? else {
            return Ok(None);
        };
        Ok(Some(NewComputer {
            provider: row.kind()?,
            image: Some(row.image),
            auto_sleep_minutes: row.auto_sleep_minutes,
        }))
    }

    /// The directory `dir` (relative to where `computer_run` starts) as a tar archive of at most
    /// `limit` bytes, waking the box. `None` when the agent has no computer, its box was never
    /// made, or the directory does not exist.
    ///
    /// # Errors
    ///
    /// When the directory cannot be packed, is larger than `limit`, or the provider fails.
    pub async fn archive(
        &self,
        agent_id: &str,
        dir: &str,
        limit: usize,
    ) -> ApiResult<Option<Vec<u8>>> {
        let made = self
            .row(agent_id)
            .await?
            .is_some_and(|row| row.provider_ref.is_some());
        if !made {
            return Ok(None);
        }
        let output = self
            .exec(
                agent_id,
                ExecRequest {
                    argv: script(ARCHIVE_SCRIPT, &[dir]),
                    stdin: None,
                    timeout: ARCHIVE_TIMEOUT,
                    // base64 takes 4 bytes for every 3, plus line breaks.
                    output_limit: limit / 3 * 4 + limit / 30 + 1024,
                },
            )
            .await?;
        if output.exit_code == Some(3) {
            return Ok(None);
        }
        let failed = |reason: String| ApiError::BadRequest("computer_file_failed", reason);
        let too_large = || {
            failed(format!(
                "{dir} is larger than {} MiB.",
                limit / (1024 * 1024)
            ))
        };
        if output.truncated {
            return Err(too_large());
        }
        let encoded: Vec<u8> = succeeded(output, "pack")?
            .into_iter()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        let archive = STANDARD
            .decode(encoded)
            .map_err(|error| failed(format!("Could not read the packed {dir}: {error}")))?;
        if archive.len() > limit {
            return Err(too_large());
        }
        Ok(Some(archive))
    }

    /// Removes the agent's computer and the box with its files. Does nothing without one.
    ///
    /// # Errors
    ///
    /// When the provider cannot remove the box; the computer is kept so this can be retried.
    pub async fn destroy(&self, agent_id: &str) -> ApiResult<()> {
        let Some(row) = self.row(agent_id).await? else {
            return Ok(());
        };
        let slot = self.slot(&row.id);
        let _lifecycle = slot.lifecycle.lock().await;
        // Again under the lock: a wake that held it may have made the box meanwhile. Gone, or
        // replaced by another computer (whose own lock this is not), means nothing is left to do.
        let Some(row) = self
            .row(agent_id)
            .await?
            .filter(|current| current.id == row.id)
        else {
            return Ok(());
        };
        if let (Ok(kind), Some(reference)) = (row.kind(), row.provider_ref.as_deref()) {
            let credentials = self.credentials_for(&row).await?;
            self.inner
                .providers
                .get(kind, &credentials)
                .destroy(reference)
                .await
                .map_err(ApiError::from)?;
        }
        sqlx::query("DELETE FROM computers WHERE id = $1")
            .bind(&row.id)
            .execute(self.inner.db.pool())
            .await?;
        lock(&self.inner.slots).remove(&row.id);
        self.inner
            .controls
            .forget(agent_id, "the computer was deleted");
        Ok(())
    }

    /// Waits for the turn of a screen action on the agent's computer, so actions run one at a
    /// time and each is checked right before it runs.
    ///
    /// # Errors
    ///
    /// When the agent has no computer.
    pub async fn screen_turn(&self, agent_id: &str) -> ApiResult<ScreenTurn> {
        let row = self.require(agent_id).await?;
        let screen = Arc::clone(&self.slot(&row.id).screen);
        Ok(ScreenTurn {
            _turn: screen.lock_owned().await,
        })
    }

    /// Waits for the turn to change a Teach session's state on the agent's computer, so the box's
    /// recorder and the session shown change in the same order. Apart from screen actions' turns,
    /// which wait for control the person teaching holds.
    ///
    /// # Errors
    ///
    /// When the agent has no computer.
    pub async fn teach_turn(&self, agent_id: &str) -> ApiResult<ScreenTurn> {
        let row = self.require(agent_id).await?;
        let teach = Arc::clone(&self.slot(&row.id).teach);
        Ok(ScreenTurn {
            _turn: teach.lock_owned().await,
        })
    }

    /// Runs one screen action (`tuttofare-drive`) in the box, waking it first, and returns its
    /// answer: `{"ok": true, "text": …, "image"?: {…}}` or `{"ok": false, "error": …}`.
    ///
    /// # Errors
    ///
    /// When the agent has no computer, the provider fails, or the box has no helper.
    pub async fn drive(
        &self,
        agent_id: &str,
        action: &serde_json::Value,
    ) -> ApiResult<serde_json::Value> {
        self.drive_up_to(agent_id, action, DRIVE_OUTPUT_LIMIT).await
    }

    /// [`Self::drive`] for the end of a Teach recording, which prints its frames.
    ///
    /// # Errors
    ///
    /// As [`Self::drive`].
    pub async fn drive_recording(
        &self,
        agent_id: &str,
        action: &serde_json::Value,
    ) -> ApiResult<serde_json::Value> {
        self.drive_up_to(agent_id, action, TEACH_OUTPUT_LIMIT).await
    }

    async fn drive_up_to(
        &self,
        agent_id: &str,
        action: &serde_json::Value,
        output_limit: usize,
    ) -> ApiResult<serde_json::Value> {
        let output = self
            .exec(
                agent_id,
                ExecRequest {
                    argv: vec![DRIVE_COMMAND.to_owned(), action.to_string()],
                    stdin: None,
                    timeout: DRIVE_TIMEOUT,
                    output_limit,
                },
            )
            .await?;
        let failed = |detail: String| ApiError::Unavailable("screen_failed", detail);
        if output.timed_out {
            return Err(failed(
                "The screen did not answer in time. Try again.".into(),
            ));
        }
        // A desktop made before the screen tools existed has no helper; Tuttofare does not
        // upgrade a box in place.
        if output.exit_code == Some(127) {
            return Err(failed(
                "This computer was made before the screen tools existed and lacks them. Ask a \
                 person to delete the computer and make a new one."
                    .into(),
            ));
        }
        serde_json::from_slice(&output.stdout).map_err(|error| {
            tracing::debug!(%error, "the screen helper's answer was not JSON");
            let stderr = String::from_utf8_lossy(&output.stderr);
            failed(format!(
                "The screen helper failed{}: {}",
                output
                    .exit_code
                    .map_or_else(String::new, |code| format!(" (exit code {code})")),
                stderr.trim()
            ))
        })
    }

    /// Throws away the recording of each Teach session whose control ended before it stopped: the
    /// person handed back, closed the screen or went idle, or the computer went away.
    pub fn spawn_teach_janitor(&self) {
        let computers = self.clone();
        let mut changes = self.inner.controls.subscribe();
        tokio::spawn(async move {
            loop {
                let (owner, recording) = match changes.recv().await {
                    Ok(ControlChange {
                        agent_id,
                        abandoned_teach: Some(recording),
                        ..
                    }) => (agent_id, recording),
                    Ok(_) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "missed changes of control; recordings may linger");
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                };
                let computers = computers.clone();
                tokio::spawn(async move {
                    computers.discard_recording(&owner, &recording).await;
                });
            }
        });
    }

    /// Stops the Teach recording `recording` on the agent's computer, if it runs, and deletes what it
    /// kept. Another recording is left alone.
    pub async fn discard_recording(&self, agent_id: &str, recording: &str) {
        let action = serde_json::json!({"action": "record_discard", "params": {"id": recording}});
        let error = match self.drive(agent_id, &action).await {
            Ok(answer) if answer.get("ok") == Some(&serde_json::Value::Bool(true)) => return,
            Ok(answer) => answer
                .get("error")
                .map_or_else(String::new, ToString::to_string),
            Err(error) => error.to_string(),
        };
        tracing::warn!(agent = %agent_id, %error, "could not discard a recording");
    }

    /// Keeps the Teach recording `recording` alive in the box: without renewals the recorder throws
    /// it away by itself, as after a restart of Tuttofare.
    pub fn renew_recording(&self, agent_id: &str, recording: &str) {
        let computers = self.clone();
        let (agent_id, action) = (
            agent_id.to_owned(),
            serde_json::json!({"action": "record_lease", "params": {"id": recording}}),
        );
        tokio::spawn(async move {
            if let Err(error) = computers.drive(&agent_id, &action).await {
                tracing::debug!(agent = %agent_id, %error, "could not renew a recording");
            }
        });
    }

    /// Runs a shell command in the box (bash when it has it), waking it first.
    ///
    /// # Errors
    ///
    /// When the command is empty or too long, the agent has no computer, or the provider fails.
    pub async fn run(
        &self,
        agent_id: &str,
        command: &str,
        timeout_secs: Option<u64>,
    ) -> ApiResult<RunOutput> {
        if command.trim().is_empty() || command.len() > MAX_COMMAND || command.contains('\0') {
            return Err(ApiError::BadRequest(
                "invalid_command",
                "Give a command of 1 byte to 64 KiB.".into(),
            ));
        }
        let secs = timeout_secs
            .unwrap_or(DEFAULT_RUN_TIMEOUT_SECS)
            .clamp(1, MAX_RUN_TIMEOUT_SECS);
        let timeout = Duration::from_secs(secs);
        let started = Instant::now();
        let output = self
            .exec(
                agent_id,
                ExecRequest {
                    argv: script(RUN_SCRIPT, &[&secs.to_string(), command]),
                    stdin: None,
                    timeout,
                    output_limit: OUTPUT_LIMIT,
                },
            )
            .await?;
        // 124 is what `timeout` exits with when it had to stop the command.
        let timed_out =
            output.timed_out || (output.exit_code == Some(124) && started.elapsed() >= timeout);
        Ok(RunOutput {
            exit_code: output.exit_code,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            timed_out,
            truncated: output.truncated,
        })
    }

    /// Reads a text file from the box, up to [`MAX_READ`] bytes.
    ///
    /// # Errors
    ///
    /// When the path is invalid, the file cannot be read, or the provider fails.
    pub async fn read_file(&self, agent_id: &str, path: &str) -> ApiResult<FileContent> {
        validate_path(path)?;
        let output = self
            .exec(
                agent_id,
                ExecRequest {
                    argv: script(READ_SCRIPT, &[&(MAX_READ + 1).to_string(), path]),
                    stdin: None,
                    timeout: FILE_TIMEOUT,
                    output_limit: MAX_READ + 1,
                },
            )
            .await?;
        let mut bytes = succeeded(output, "read")?;
        let truncated = bytes.len() > MAX_READ;
        bytes.truncate(MAX_READ);
        Ok(FileContent {
            content: String::from_utf8_lossy(&bytes).into_owned(),
            truncated,
        })
    }

    /// Writes a file in the box, creating its directory. Returns the bytes written.
    ///
    /// # Errors
    ///
    /// When the path or content is invalid, the file cannot be written, or the provider fails.
    pub async fn write_file(&self, agent_id: &str, path: &str, content: &str) -> ApiResult<usize> {
        validate_path(path)?;
        if content.len() > MAX_WRITE {
            return Err(ApiError::BadRequest(
                "file_too_large",
                "Write at most 1 MiB at a time.".into(),
            ));
        }
        let output = self
            .exec(
                agent_id,
                ExecRequest {
                    argv: script(WRITE_SCRIPT, &[path]),
                    stdin: Some(content.as_bytes().to_vec()),
                    timeout: FILE_TIMEOUT,
                    output_limit: OUTPUT_LIMIT,
                },
            )
            .await?;
        succeeded(output, "write")?;
        Ok(content.len())
    }

    /// Puts idle boxes to sleep every [`SWEEP_EVERY`], also those left awake by an earlier run
    /// of the server.
    pub fn spawn_sweeper(&self) {
        self.inner.controls.spawn_sweeper();
        self.spawn_teach_janitor();
        let computers = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SWEEP_EVERY);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                if let Err(error) = computers.sweep().await {
                    tracing::warn!(%error, "could not put idle computers to sleep");
                }
            }
        });
    }

    /// Puts every box that has been idle too long to sleep. Returns how many went to sleep.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn sweep(&self) -> ApiResult<usize> {
        let rows: Vec<ComputerRow> = sqlx::query_as(concat!(
            "SELECT ",
            columns!(),
            " FROM computers WHERE state = 'awake' AND auto_sleep_minutes > 0 \
             AND COALESCE(last_active_at, 0) + auto_sleep_minutes * 60000 <= $1"
        ))
        .bind(now_millis())
        .fetch_all(self.inner.db.pool())
        .await?;
        let mut slept = 0;
        for row in rows {
            match self.put_to_sleep(&row, true).await {
                Ok(true) => {
                    tracing::info!(computer = %row.id, agent = %row.agent_id, "computer is idle; put it to sleep");
                    slept += 1;
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(computer = %row.id, %error, "could not put an idle computer to sleep");
                }
            }
        }
        Ok(slept)
    }

    async fn exec(&self, agent_id: &str, request: ExecRequest) -> ApiResult<ExecOutput> {
        let row = self.require(agent_id).await?;
        // Busy before waking, so the sweep cannot put the box to sleep in between.
        let _busy = Busy::enter(self.slot(&row.id));
        let reference = self.ensure_awake(&row).await?;
        let credentials = self.credentials_for(&row).await?;
        let output = self
            .inner
            .providers
            .get(row.kind()?, &credentials)
            .exec(&reference, request)
            .await
            .map_err(ApiError::from);
        self.touch(&row.id).await?;
        output
    }

    /// Makes sure the box exists and runs. Returns the provider's handle for it.
    async fn ensure_awake(&self, row: &ComputerRow) -> ApiResult<String> {
        let credentials = self.credentials_for(row).await?;
        let provider = self.inner.providers.get(row.kind()?, &credentials);
        let slot = self.slot(&row.id);
        let _lifecycle = slot.lifecycle.lock().await;
        // Again under the lock: the computer may have been deleted (or replaced) while this waited,
        // and a box made for it now would belong to nothing.
        let row = self
            .row(&row.agent_id)
            .await?
            .filter(|current| current.id == row.id)
            .ok_or_else(no_computer)?;
        match self.wake_box(provider, &row).await {
            Ok(reference) => {
                self.record(&row.id, ComputerState::Awake, Some(&reference))
                    .await?;
                self.touch(&row.id).await?;
                Ok(reference)
            }
            Err(error) => {
                self.record_error(&row.id, &error.to_string()).await?;
                Err(error.into())
            }
        }
    }

    /// Wakes the box, making it first when the provider has none. Its handle is recorded as soon as
    /// it is known, before the box is made when the provider names boxes itself, so deleting the
    /// computer reaches a box whose making or first start failed.
    async fn wake_box(
        &self,
        provider: Provider<'_>,
        row: &ComputerRow,
    ) -> Result<String, ProviderError> {
        let spec = row.spec();
        let known = row
            .provider_ref
            .clone()
            .or_else(|| provider.reference(&spec));
        if row.provider_ref.is_none()
            && let Some(reference) = &known
        {
            self.remember(&row.id, reference).await?;
        }
        let state = match known.as_deref() {
            Some(reference) => provider.state(reference).await?,
            None => BoxState::Missing,
        };
        let reference = match (state, known) {
            (BoxState::Awake, Some(reference)) => return Ok(reference),
            (BoxState::Asleep, Some(reference)) => reference,
            _ => {
                let reference = provider.create(&spec).await?;
                self.remember(&row.id, &reference).await?;
                reference
            }
        };
        provider.wake(&reference).await?;
        Ok(reference)
    }

    /// Records the provider's handle for the computer's box.
    async fn remember(&self, id: &str, reference: &str) -> Result<(), ProviderError> {
        sqlx::query("UPDATE computers SET provider_ref = $1, updated_at = $2 WHERE id = $3")
            .bind(reference)
            .bind(now_millis())
            .bind(id)
            .execute(self.inner.db.pool())
            .await
            .map_err(|error| ProviderError::Failed(format!("could not record the box: {error}")))
            .and_then(|done| {
                (done.rows_affected() > 0)
                    .then_some(())
                    .ok_or_else(|| ProviderError::Failed("the computer was deleted".into()))
            })
    }

    /// Stops the box. With `only_if_idle`, leaves it running when a command runs in it or it was
    /// used since `row` was read. True when it went to sleep.
    async fn put_to_sleep(&self, row: &ComputerRow, only_if_idle: bool) -> ApiResult<bool> {
        let credentials = self.credentials_for(row).await?;
        let provider = self.inner.providers.get(row.kind()?, &credentials);
        let slot = self.slot(&row.id);
        let _lifecycle = slot.lifecycle.lock().await;
        if only_if_idle {
            let current = self.require(&row.agent_id).await?;
            if slot.running.load(Ordering::SeqCst) > 0
                || current.last_active_at != row.last_active_at
            {
                return Ok(false);
            }
        }
        if let Some(reference) = row.provider_ref.as_deref() {
            let result = match provider.state(reference).await {
                Ok(BoxState::Awake) => provider.sleep(reference).await,
                Ok(BoxState::Asleep | BoxState::Missing) => Ok(()),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                self.record_error(&row.id, &error.to_string()).await?;
                return Err(error.into());
            }
        }
        self.record(&row.id, ComputerState::Asleep, None).await?;
        Ok(true)
    }

    async fn row(&self, agent_id: &str) -> ApiResult<Option<ComputerRow>> {
        Ok(sqlx::query_as(concat!(
            "SELECT ",
            columns!(),
            " FROM computers WHERE agent_id = $1"
        ))
        .bind(agent_id)
        .fetch_optional(self.inner.db.pool())
        .await?)
    }

    async fn require(&self, agent_id: &str) -> ApiResult<ComputerRow> {
        self.row(agent_id).await?.ok_or_else(no_computer)
    }

    /// Stores a state the provider confirmed, and clears the last error.
    async fn record(
        &self,
        id: &str,
        state: ComputerState,
        reference: Option<&str>,
    ) -> ApiResult<()> {
        sqlx::query(
            "UPDATE computers SET state = $1, provider_ref = COALESCE($2, provider_ref), \
             last_error = NULL, updated_at = $3 WHERE id = $4",
        )
        .bind(state.as_str())
        .bind(reference)
        .bind(now_millis())
        .bind(id)
        .execute(self.inner.db.pool())
        .await?;
        Ok(())
    }

    async fn record_error(&self, id: &str, error: &str) -> ApiResult<()> {
        sqlx::query("UPDATE computers SET last_error = $1, updated_at = $2 WHERE id = $3")
            .bind(error)
            .bind(now_millis())
            .bind(id)
            .execute(self.inner.db.pool())
            .await?;
        Ok(())
    }

    async fn touch(&self, id: &str) -> ApiResult<()> {
        sqlx::query("UPDATE computers SET last_active_at = $1 WHERE id = $2")
            .bind(now_millis())
            .bind(id)
            .execute(self.inner.db.pool())
            .await?;
        Ok(())
    }

    fn slot(&self, id: &str) -> Arc<Slot> {
        Arc::clone(lock(&self.inner.slots).entry(id.to_owned()).or_default())
    }
}

/// `sh -c <script> sh <args…>`: arguments reach the script as `$1`, `$2`, … and are never parsed
/// as shell code.
fn script(body: &str, args: &[&str]) -> Vec<String> {
    let mut command = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        body.to_owned(),
        "sh".to_owned(),
    ];
    command.extend(args.iter().map(|arg| (*arg).to_owned()));
    command
}

fn succeeded(output: ExecOutput, action: &str) -> ApiResult<Vec<u8>> {
    if output.exit_code == Some(0) {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let reason = stderr.trim();
    Err(ApiError::BadRequest(
        "computer_file_failed",
        if reason.is_empty() {
            format!("Could not {action} the file.")
        } else {
            format!("Could not {action} the file: {reason}")
        },
    ))
}

fn validate_path(path: &str) -> ApiResult<()> {
    if path.is_empty() || path.len() > 4096 || path.contains('\0') {
        return Err(ApiError::BadRequest(
            "invalid_path",
            "Give a path of 1 to 4096 bytes.".into(),
        ));
    }
    Ok(())
}

/// An image reference such as `ubuntu:24.04` or `ghcr.io/org/box@sha256:…`.
pub(crate) fn validate_image(image: &str) -> ApiResult<String> {
    let image = image.trim();
    let valid = !image.is_empty()
        && image.len() <= 255
        && !image.starts_with('-')
        && image
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-/:@".contains(c));
    if !valid {
        return Err(ApiError::BadRequest(
            "invalid_image",
            "Enter an image such as ubuntu:24.04.".into(),
        ));
    }
    Ok(image.to_owned())
}

pub(crate) fn validate_auto_sleep(minutes: i64) -> ApiResult<i64> {
    if !(0..=MAX_AUTO_SLEEP_MINUTES).contains(&minutes) {
        return Err(ApiError::BadRequest(
            "invalid_auto_sleep",
            format!("Auto-sleep must be 0 (never) to {MAX_AUTO_SLEEP_MINUTES} minutes."),
        ));
    }
    Ok(minutes)
}

fn key_secret(kind: ComputerProviderKind) -> ApiResult<&'static str> {
    kind.key_secret().ok_or_else(|| {
        ApiError::BadRequest(
            "no_key",
            format!("{} does not use an API key.", kind.as_str()),
        )
    })
}

fn no_computer() -> ApiError {
    ApiError::Conflict("no_computer", "This agent has no computer.".into())
}

impl From<ProviderError> for ApiError {
    fn from(error: ProviderError) -> Self {
        Self::Unavailable("computer_unavailable", error.to_string())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_images() {
        for good in ["ubuntu:24.04", "ghcr.io/org/box@sha256:abc", "debian"] {
            assert!(validate_image(good).is_ok(), "{good}");
        }
        for bad in ["", "-rm", "ubuntu 24", "a;b", &"x".repeat(256)] {
            assert!(validate_image(bad).is_err(), "{bad:?}");
        }
    }

    /// Runs a real container through the Docker provider. Needs a Docker engine:
    /// `cargo test -p tuttofare-server -- --ignored real_docker`.
    #[tokio::test]
    #[ignore = "needs docker"]
    async fn real_docker_lifecycle() {
        let providers = Providers::new(&crate::config::ComputerArgs {
            docker_bin: "docker".into(),
            docker_image: "ubuntu:24.04".into(),
            boat_api_url: "http://127.0.0.1:9".into(),
            boat_client_id: None,
            boat_client_secret: None,
            boat_oauth_issuer: "http://127.0.0.1:9".into(),
        });
        let credentials = Credentials::default();
        let docker = providers.get(ComputerProviderKind::Docker, &credentials);
        assert!(docker.info().await.available, "docker is not available");
        let spec = BoxSpec {
            computer_id: format!("test-{}", uuid::Uuid::now_v7()),
            agent_id: "test".into(),
            image: "ubuntu:24.04".into(),
        };
        let reference = docker.reference(&spec).unwrap();
        assert_eq!(docker.state(&reference).await.unwrap(), BoxState::Missing);
        let reference = docker.create(&spec).await.unwrap();
        docker.wake(&reference).await.unwrap();
        assert_eq!(docker.state(&reference).await.unwrap(), BoxState::Awake);
        let exec = |argv: Vec<String>, stdin: Option<&str>| {
            docker.exec(
                &reference,
                ExecRequest {
                    argv,
                    stdin: stdin.map(|text| text.as_bytes().to_vec()),
                    timeout: Duration::from_secs(30),
                    output_limit: OUTPUT_LIMIT,
                },
            )
        };
        let written = exec(script(WRITE_SCRIPT, &["notes/a.txt"]), Some("kept\n"))
            .await
            .unwrap();
        assert_eq!(written.exit_code, Some(0), "{written:?}");
        let run = exec(script(RUN_SCRIPT, &["5", "echo $0; pwd; sleep 10"]), None)
            .await
            .unwrap();
        assert_eq!(run.exit_code, Some(124), "timed out: {run:?}");
        assert_eq!(String::from_utf8_lossy(&run.stdout), "bash\n/root\n");

        docker.sleep(&reference).await.unwrap();
        assert_eq!(docker.state(&reference).await.unwrap(), BoxState::Asleep);
        docker.wake(&reference).await.unwrap();
        let read = exec(script(READ_SCRIPT, &["100", "notes/a.txt"]), None)
            .await
            .unwrap();
        assert_eq!(read.stdout, b"kept\n", "files survive sleep");

        docker.destroy(&reference).await.unwrap();
        assert_eq!(docker.state(&reference).await.unwrap(), BoxState::Missing);
        docker.destroy(&reference).await.unwrap();
    }

    #[test]
    fn scripts_take_arguments_as_data() {
        assert_eq!(
            script(READ_SCRIPT, &["10", "$(rm -rf /)"]),
            ["sh", "-c", READ_SCRIPT, "sh", "10", "$(rm -rf /)"]
        );
    }
}
