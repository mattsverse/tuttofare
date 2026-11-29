//! Signing in to boat.dev with OAuth, the other way to connect a space's boat account besides
//! pasting an API key.
//!
//! The server's operator registers a boat OAuth app and gives Tuttofare its client ID (and secret,
//! for a server app). An owner then signs in from Settings → Computers: the browser goes to boat's
//! authorization endpoint with PKCE (S256) and `state`, and comes back to [`CALLBACK_PATH`]. The
//! endpoints come from boat's authorization server metadata (RFC 8414).
//!
//! The tokens are kept as the space's server-only secret [`TOKENS_SECRET`]. Access tokens last an
//! hour; [`OAuth::access_token`] renews them shortly before they expire, or when boat refuses one.
//! boat rotates refresh tokens and ends the connection when an old one is used again, so renewals
//! and every other change to a space's sign-in run one at a time, and each renewal is saved before
//! it is used. A renewal whose answer is lost is sent again at once, inside the minute boat allows.
//! Only `invalid_grant` ends a sign-in; throttling and outages keep it and back off.
//!
//! Tokens remember the issuer and client they came from. When the server's boat app changes, they
//! count as signed out and are never sent anywhere, so the new client secret cannot reach the old
//! server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::StatusCode;
use reqwest::header::ACCEPT;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::NAME;
use crate::computers::provider::ProviderError;
use crate::db::Db;
use crate::error::ApiResult;
use crate::secrets::{self, Cipher};
use crate::time::now_millis;

/// Where boat sends the browser back. Register `<origin>` followed by this as the app's redirect URI.
pub const CALLBACK_PATH: &str = "/api/v1/computer-providers/oauth/callback";
/// The secret that holds a space's boat sign-in.
pub const TOKENS_SECRET: &str = "BOAT_OAUTH";
/// What Tuttofare does on the account: check it, and make (from saved snapshots too), run, show,
/// stop and delete its own boxes.
pub(crate) const SCOPES: &[&str] = &[
    "account.read",
    "sandbox.read",
    "sandbox.create",
    "sandbox.resume",
    "sandbox.stop",
    // Only boxes Tuttofare's sign-in made. Boxes made earlier with an API key stay that key's to
    // delete; the web app warns before switching.
    "sandbox.delete-own",
    "exec",
    "desktop",
    // Starting a box `from` a saved snapshot.
    "snapshot.read",
];

const TIMEOUT: Duration = Duration::from_secs(15);
/// How long a sign-in may take in the browser.
const FLOW_TTL: Duration = Duration::from_mins(15);
/// Access tokens are renewed this long before they expire (or at half their life, when shorter).
const REFRESH_MARGIN: Duration = Duration::from_mins(5);
/// How long to wait before resending a renewal whose answer was lost.
const RESEND_AFTER: Duration = Duration::from_secs(1);
/// How long a renewal with lost answers keeps being resent. boat takes the same refresh token
/// again for a minute after it rotated it, and ends the connection when it comes back later.
const RESEND_WINDOW: Duration = Duration::from_secs(50);
/// How long to leave a space's renewals alone after one failed, when boat does not say.
const BACKOFF: Duration = Duration::from_secs(30);
/// The longest `Retry-After` honoured.
const MAX_BACKOFF: Duration = Duration::from_mins(10);

/// The boat OAuth app this server signs in with.
#[derive(Debug, Clone)]
pub struct Client {
    pub id: String,
    /// `None` for an app made with `--no-secret`.
    pub secret: Option<String>,
    /// The authorization server, such as `https://boat.dev`.
    pub issuer: String,
}

/// A space's boat sign-in.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    /// Epoch milliseconds.
    expires_at: i64,
    /// When to renew the access token, in epoch milliseconds.
    refresh_at: i64,
    token_endpoint: String,
    revocation_endpoint: Option<String>,
    /// The issuer and client the tokens came from.
    issuer: String,
    client_id: String,
}

impl Tokens {
    /// Whether the tokens belong to `client`: anything else must never see them, nor its secret.
    fn belong_to(&self, client: &Client) -> bool {
        let same_issuer = self.issuer.trim_end_matches('/') == client.issuer.trim_end_matches('/');
        same_issuer && self.client_id == client.id
    }
}

/// A sign-in waiting for the browser to come back.
#[derive(Debug)]
struct Flow {
    /// Only the person who started the sign-in can finish it.
    user_id: String,
    space_id: String,
    issuer: String,
    expects_iss: bool,
    token_endpoint: String,
    revocation_endpoint: Option<String>,
    verifier: String,
    redirect_uri: String,
    started: Instant,
}

#[derive(Debug, Deserialize)]
struct Metadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    revocation_endpoint: Option<String>,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ErrorResponse {
    error: String,
    error_description: Option<String>,
}

/// What a token request ended with when it did not succeed.
#[derive(Debug)]
enum TokenError {
    /// `invalid_grant`: the sign-in is over and the space must sign in again.
    Rejected(String),
    /// boat asked to slow down (429, 408), for how long when it said.
    Throttled(String, Option<Duration>),
    /// No answer, or a server error: boat may have acted on the request.
    Unknown(String),
    /// Any other refusal, such as a misconfigured client. The sign-in is kept.
    Failed(String),
}

impl TokenError {
    fn message(self) -> String {
        match self {
            Self::Rejected(message)
            | Self::Throttled(message, _)
            | Self::Unknown(message)
            | Self::Failed(message) => message,
        }
    }
}

/// When to send a renewal again. boat may rotate the tokens without its answer arriving, and takes
/// the same refresh token again for a minute after that, so once an answer is lost, keep resending
/// (through throttling too) while each attempt can still finish inside [`RESEND_WINDOW`], and never
/// after it.
#[derive(Debug)]
struct Resend {
    deadline: Instant,
    /// Whether an answer was lost, so boat may already have rotated the tokens.
    uncertain: bool,
}

/// The next attempt at a renewal: after `wait`, with `timeout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Attempt {
    wait: Duration,
    timeout: Duration,
}

impl Resend {
    /// Before the first attempt, sent at `now`.
    fn starting(now: Instant) -> Self {
        Self {
            deadline: now + RESEND_WINDOW,
            uncertain: false,
        }
    }

    /// The attempt to make after one ended at `now`, with `error` (`None` when it succeeded), if
    /// there is one.
    fn after(&mut self, error: Option<&TokenError>, now: Instant) -> Option<Attempt> {
        let wait = match error? {
            TokenError::Unknown(_) => {
                self.uncertain = true;
                RESEND_AFTER
            }
            TokenError::Throttled(_, after) if self.uncertain => {
                after.unwrap_or(RESEND_AFTER).max(RESEND_AFTER)
            }
            _ => return None,
        };
        // A `Retry-After` past what an `Instant` holds is past the deadline too.
        let left = self
            .deadline
            .saturating_duration_since(now.checked_add(wait)?);
        (!left.is_zero()).then_some(Attempt {
            wait,
            timeout: left.min(TIMEOUT),
        })
    }
}

/// The query boat sends the browser back with.
#[derive(Debug, Deserialize)]
pub struct Callback {
    pub state: Option<String>,
    pub code: Option<String>,
    pub iss: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// How a sign-in that came back failed: the space it was for, when known, and why.
pub(crate) type SignInFailure = (Option<String>, String);

/// boat sign-ins: starting and finishing them, and keeping each space's tokens fresh.
#[derive(Debug, Clone)]
pub(crate) struct OAuth {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    db: Db,
    cipher: Cipher,
    http: reqwest::Client,
    /// `None` when the server has no boat OAuth app: only API keys work.
    client: Option<Client>,
    /// By `state`.
    flows: Mutex<HashMap<String, Flow>>,
    /// One change at a time to each space's sign-in.
    gates: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Spaces whose renewals wait until then, after a failure.
    backoff: Mutex<HashMap<String, Instant>>,
}

impl OAuth {
    #[must_use]
    pub(crate) fn new(db: Db, cipher: Cipher, client: Option<Client>) -> Self {
        Self {
            inner: Arc::new(Inner {
                db,
                cipher,
                http: crate::runtime::http_client(None).unwrap_or_default(),
                client,
                flows: Mutex::default(),
                gates: Mutex::default(),
                backoff: Mutex::default(),
            }),
        }
    }

    /// Whether this server can sign in to boat.
    #[must_use]
    pub(crate) fn available(&self) -> bool {
        self.inner.client.is_some()
    }

    /// Whether `space_id` is signed in.
    pub(crate) async fn signed_in(&self, space_id: &str) -> ApiResult<bool> {
        Ok(self.tokens(space_id).await?.is_some())
    }

    /// Begins a sign-in for `space_id` and returns the URL to send the browser to.
    ///
    /// # Errors
    ///
    /// When the server has no boat OAuth app, or boat's metadata cannot be read.
    pub(crate) async fn start(
        &self,
        user_id: &str,
        space_id: &str,
        redirect_uri: String,
    ) -> Result<String, String> {
        let client =
            self.inner.client.as_ref().ok_or_else(|| {
                "This server has no boat.dev OAuth app. Use an API key.".to_owned()
            })?;
        let metadata = self.metadata(client).await?;
        let verifier = crate::auth::new_token();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = crate::auth::new_token();
        let mut url = reqwest::Url::parse(&metadata.authorization_endpoint)
            .map_err(|error| format!("boat's sign-in URL is not valid: {error}"))?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &client.id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("scope", &SCOPES.join(" "))
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        let flow = Flow {
            user_id: user_id.to_owned(),
            space_id: space_id.to_owned(),
            issuer: metadata.issuer,
            expects_iss: metadata.authorization_response_iss_parameter_supported,
            token_endpoint: metadata.token_endpoint,
            revocation_endpoint: metadata.revocation_endpoint,
            verifier,
            redirect_uri,
            started: Instant::now(),
        };
        {
            let mut flows = lock(&self.inner.flows);
            flows.retain(|_, flow| flow.started.elapsed() < FLOW_TTL);
            flows.insert(state, flow);
        }
        Ok(url.into())
    }

    async fn metadata(&self, client: &Client) -> Result<Metadata, String> {
        let url = format!(
            "{}/.well-known/oauth-authorization-server",
            client.issuer.trim_end_matches('/')
        );
        let response = self
            .inner
            .http
            .get(&url)
            .timeout(TIMEOUT)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| format!("Could not reach boat: {error}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "boat's sign-in settings answered {}.",
                response.status()
            ));
        }
        response
            .json()
            .await
            .map_err(|error| format!("boat's sign-in settings are not valid: {error}"))
    }

    /// Completes a sign-in when the browser comes back, replacing any API key of the space.
    /// Returns the space's id.
    ///
    /// # Errors
    ///
    /// The space (when known) and a message for the person.
    pub(crate) async fn finish(
        &self,
        user_id: &str,
        callback: Callback,
    ) -> Result<String, SignInFailure> {
        // In a task of its own: boat replaces the space's previous tokens when it answers the
        // exchange, so a browser that goes away mid-way must not stop the new ones being saved.
        let this = self.clone();
        let user_id = user_id.to_owned();
        tokio::spawn(async move { this.complete(&user_id, callback).await })
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "a boat sign-in failed");
                Err((None, "Could not finish the sign-in.".to_owned()))
            })
    }

    async fn complete(&self, user_id: &str, callback: Callback) -> Result<String, SignInFailure> {
        let state = callback
            .state
            .ok_or_else(|| (None, "The sign-in came back without its state.".to_owned()))?;
        let flow = lock(&self.inner.flows)
            .remove(&state)
            .filter(|flow| flow.started.elapsed() < FLOW_TTL && flow.user_id == user_id)
            .ok_or_else(|| (None, "This sign-in expired. Start it again.".to_owned()))?;
        let space = Some(flow.space_id.clone());
        let fail = |message: String| (space.clone(), message);
        if let Some(error) = callback.error {
            return Err(fail(if error == "access_denied" {
                "The boat.dev sign-in was cancelled.".to_owned()
            } else {
                let detail = callback
                    .error_description
                    .map_or_else(String::new, |description| format!(": {description}"));
                format!("boat said {error}{detail}.")
            }));
        }
        // RFC 9207: an `iss` from another server means the answer is not from this sign-in.
        let iss_matches = callback.iss.as_deref().map_or(!flow.expects_iss, |iss| {
            iss.trim_end_matches('/') == flow.issuer.trim_end_matches('/')
        });
        if !iss_matches {
            return Err(fail(
                "The sign-in came back from another server.".to_owned(),
            ));
        }
        let code = callback
            .code
            .ok_or_else(|| fail("The sign-in came back without a code.".to_owned()))?;
        let client = self
            .inner
            .client
            .as_ref()
            .ok_or_else(|| fail("This server has no boat.dev OAuth app.".to_owned()))?;
        let form = vec![
            ("grant_type", "authorization_code".to_owned()),
            ("code", code),
            ("redirect_uri", flow.redirect_uri.clone()),
            ("code_verifier", flow.verifier.clone()),
        ];
        // From the exchange to the save, so that of two sign-ins finishing together, the one boat
        // issued last is the one kept, and no renewal of the previous sign-in overwrites it.
        let _guard = self.gate(&flow.space_id).await;
        // Whoever started the sign-in may have lost the right to manage the space since. Checked
        // before the exchange, which replaces the account's previous tokens at boat.
        let still_owner = crate::spaces::role(&self.inner.db, user_id, &flow.space_id)
            .await
            .map_err(|error| {
                tracing::error!(%error, "could not check a boat sign-in's space");
                fail("Could not save the sign-in.".to_owned())
            })?
            == Some(crate::spaces::SpaceRole::Owner);
        if !still_owner {
            return Err((
                None,
                "Only owners of the space can connect boat.dev.".to_owned(),
            ));
        }
        let (tokens, scope) = self
            .token_request(client, &flow.token_endpoint, form, TIMEOUT)
            .await
            .map_err(|error| fail(format!("Could not finish the sign-in: {}", error.message())))?;
        let tokens = Tokens {
            revocation_endpoint: flow.revocation_endpoint.clone(),
            ..tokens
        };
        // People can untick scopes on boat's consent screen.
        let missing = missing_scopes(scope.as_deref());
        if !missing.is_empty() {
            self.revoke(&tokens).await;
            return Err(fail(format!(
                "Tuttofare needs every permission it asks boat.dev for. Sign in again and keep {} ticked.",
                missing.join(", ")
            )));
        }
        // The previous tokens are gone at boat by now: keep trying to save these.
        self.save_rotated(&flow.space_id, &tokens)
            .await
            .map_err(|error| {
                tracing::error!(%error, "could not save a boat sign-in");
                fail("Could not save the sign-in.".to_owned())
            })?;
        lock(&self.inner.backoff).remove(&flow.space_id);
        secrets::local::delete(&self.inner.db, &flow.space_id, super::API_KEY_SECRET)
            .await
            .map_err(|error| {
                tracing::error!(%error, "could not remove the API key a boat sign-in replaced");
                fail("Could not save the sign-in.".to_owned())
            })?;
        Ok(flow.space_id)
    }

    /// The space's access token, renewed first when it is about to expire, or when boat refused
    /// `refused` (the token last used).
    ///
    /// # Errors
    ///
    /// When the space is not signed in, or boat ended the sign-in.
    pub(crate) async fn access_token(
        &self,
        space_id: &str,
        refused: Option<&str>,
    ) -> Result<String, ProviderError> {
        let tokens = self
            .tokens(space_id)
            .await
            .map_err(|error| stored(&error))?
            .ok_or_else(signed_out)?;
        let wanted = refused.is_some_and(|seen| seen == tokens.access_token)
            || now_millis() >= tokens.refresh_at;
        if !wanted {
            return Ok(tokens.access_token);
        }
        // Renew in a task of its own: boat may rotate the tokens before answering, so a caller
        // going away (a closed browser tab) must not stop the renewal before it saves them.
        let this = self.clone();
        let space = space_id.to_owned();
        tokio::spawn(async move { this.renew(&space, &tokens.access_token).await })
            .await
            .map_err(|error| {
                ProviderError::Failed(format!("the boat sign-in renewal failed: {error}"))
            })?
    }

    /// Renews the space's tokens unless someone else already replaced `seen`, the access token
    /// the caller found stale or refused.
    async fn renew(&self, space_id: &str, seen: &str) -> Result<String, ProviderError> {
        let _guard = self.gate(space_id).await;
        // Another caller may have renewed them, or the space reconnected, while this one waited.
        let Some(current) = self
            .tokens(space_id)
            .await
            .map_err(|error| stored(&error))?
        else {
            return Err(signed_out());
        };
        if current.access_token != seen {
            return Ok(current.access_token);
        }
        let (Some(client), Some(refresh_token)) =
            (self.inner.client.as_ref(), current.refresh_token.clone())
        else {
            // Nothing to renew with: use the token while boat takes it.
            return Ok(current.access_token);
        };
        let waiting = lock(&self.inner.backoff)
            .get(space_id)
            .is_some_and(|until| Instant::now() < *until);
        if waiting {
            return usable(
                current,
                "boat asked Tuttofare to wait before renewing the sign-in",
            );
        }
        let form = vec![
            ("grant_type", "refresh_token".to_owned()),
            ("refresh_token", refresh_token.clone()),
        ];
        let mut resend = Resend::starting(Instant::now());
        let mut timeout = TIMEOUT;
        let answer = loop {
            let answer = self
                .token_request(client, &current.token_endpoint, form.clone(), timeout)
                .await;
            let Some(next) = resend.after(answer.as_ref().err(), Instant::now()) else {
                break answer;
            };
            tokio::time::sleep(next.wait).await;
            timeout = next.timeout;
        };
        match answer {
            Ok((fresh, _)) => {
                let fresh = Tokens {
                    // A server that does not rotate refresh tokens leaves the old one in use.
                    refresh_token: fresh.refresh_token.or(Some(refresh_token)),
                    revocation_endpoint: current.revocation_endpoint,
                    ..fresh
                };
                self.save_rotated(space_id, &fresh).await?;
                lock(&self.inner.backoff).remove(space_id);
                Ok(fresh.access_token)
            }
            Err(TokenError::Rejected(reason)) => {
                tracing::warn!(space = %space_id, %reason, "boat ended a sign-in");
                secrets::local::delete(&self.inner.db, space_id, TOKENS_SECRET)
                    .await
                    .map_err(|error| stored(&error))?;
                Err(ProviderError::Unavailable(
                    NAME,
                    format!(
                        "boat ended the sign-in ({reason}), for example because the same boat account \
                         was signed in from another space. Connect boat.dev again in Settings, Computers."
                    ),
                ))
            }
            Err(error) => {
                let wait = match &error {
                    TokenError::Throttled(_, Some(wait)) => (*wait).min(MAX_BACKOFF),
                    _ => BACKOFF,
                };
                lock(&self.inner.backoff).insert(space_id.to_owned(), Instant::now() + wait);
                let reason = error.message();
                tracing::warn!(space = %space_id, %reason, "could not renew a boat sign-in yet");
                usable(current, &reason)
            }
        }
    }

    /// Saves tokens boat just issued, trying again for a while when the database fails: those they
    /// replaced stop working within a minute at most.
    async fn save_rotated(&self, space_id: &str, tokens: &Tokens) -> Result<(), ProviderError> {
        let deadline = Instant::now() + RESEND_WINDOW;
        loop {
            match self.save(space_id, tokens).await {
                Ok(()) => return Ok(()),
                Err(error) if Instant::now() + RESEND_AFTER < deadline => {
                    tracing::warn!(space = %space_id, %error, "could not save a renewed boat sign-in yet");
                    tokio::time::sleep(RESEND_AFTER).await;
                }
                Err(error) => {
                    tracing::error!(space = %space_id, %error, "lost a renewed boat sign-in");
                    return Err(stored(&error));
                }
            }
        }
    }

    /// Holds `space_id`'s sign-in still: renewals, sign-ins and sign-outs wait for each other.
    async fn gate(&self, space_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = Arc::clone(
            lock(&self.inner.gates)
                .entry(space_id.to_owned())
                .or_default(),
        );
        gate.lock_owned().await
    }

    /// Connects the space with an API key in place of its sign-in, in one step that renewals and
    /// sign-ins wait for.
    pub(crate) async fn replace_with_key(&self, space_id: &str, key: &str) -> ApiResult<()> {
        let _guard = self.gate(space_id).await;
        secrets::local::put(
            &self.inner.db,
            &self.inner.cipher,
            space_id,
            super::API_KEY_SECRET,
            key,
        )
        .await?;
        self.forget(space_id).await
    }

    /// Forgets how the space connected boat: its API key and its sign-in, in one step that key
    /// replacements, sign-ins and renewals wait for.
    pub(crate) async fn disconnect(&self, space_id: &str) -> ApiResult<()> {
        let _guard = self.gate(space_id).await;
        secrets::local::delete(&self.inner.db, space_id, super::API_KEY_SECRET).await?;
        self.forget(space_id).await
    }

    /// Ends and forgets the space's sign-in. The caller holds its gate.
    async fn forget(&self, space_id: &str) -> ApiResult<()> {
        lock(&self.inner.backoff).remove(space_id);
        if let Some(tokens) = self.tokens(space_id).await? {
            self.revoke(&tokens).await;
        }
        secrets::local::delete(&self.inner.db, space_id, TOKENS_SECRET).await?;
        Ok(())
    }

    /// The space's sign-in, when it belongs to this server's boat app.
    async fn tokens(&self, space_id: &str) -> ApiResult<Option<Tokens>> {
        let value =
            secrets::local::value(&self.inner.db, &self.inner.cipher, space_id, TOKENS_SECRET)
                .await?;
        let Some(value) = value else {
            return Ok(None);
        };
        let tokens: Tokens = match serde_json::from_str(&value) {
            Ok(tokens) => tokens,
            Err(error) => {
                tracing::warn!(space = %space_id, %error, "a stored boat sign-in is not valid");
                return Ok(None);
            }
        };
        let current = self
            .inner
            .client
            .as_ref()
            .is_some_and(|client| tokens.belong_to(client));
        if !current {
            tracing::warn!(space = %space_id, "a boat sign-in is for another boat app; connect again");
            return Ok(None);
        }
        Ok(Some(tokens))
    }

    async fn save(&self, space_id: &str, tokens: &Tokens) -> ApiResult<()> {
        let value = serde_json::to_string(tokens).map_err(|error| {
            crate::error::ApiError::Internal(format!("could not store a boat sign-in: {error}"))
        })?;
        secrets::local::put(
            &self.inner.db,
            &self.inner.cipher,
            space_id,
            TOKENS_SECRET,
            &value,
        )
        .await?;
        Ok(())
    }

    /// Ends the sign-in at boat. A failure only leaves the tokens until they expire.
    async fn revoke(&self, tokens: &Tokens) {
        let (Some(client), Some(endpoint), Some(refresh_token)) = (
            self.inner.client.as_ref(),
            tokens.revocation_endpoint.as_deref(),
            tokens.refresh_token.as_deref(),
        ) else {
            return;
        };
        let mut form = vec![
            ("token", refresh_token.to_owned()),
            ("token_type_hint", "refresh_token".to_owned()),
        ];
        add_client(&mut form, client);
        let result = self
            .inner
            .http
            .post(endpoint)
            .timeout(TIMEOUT)
            .form(&form)
            .send()
            .await;
        match result {
            Ok(response) if response.status().is_success() => {}
            Ok(response) => {
                tracing::warn!(status = %response.status(), "boat did not revoke a sign-in");
            }
            Err(error) => tracing::warn!(%error, "could not revoke a boat sign-in"),
        }
    }

    /// Asks boat for tokens. Returns them with the scopes boat granted.
    async fn token_request(
        &self,
        client: &Client,
        endpoint: &str,
        mut form: Vec<(&'static str, String)>,
        timeout: Duration,
    ) -> Result<(Tokens, Option<String>), TokenError> {
        add_client(&mut form, client);
        let response = self
            .inner
            .http
            .post(endpoint)
            .timeout(timeout)
            .header(ACCEPT, "application/json")
            .form(&form)
            .send()
            .await
            .map_err(|error| {
                TokenError::Unknown(format!("could not reach boat: {}", error.without_url()))
            })?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse().ok())
                .map(Duration::from_secs);
            let error = response.json::<ErrorResponse>().await.ok();
            let detail = error.as_ref().map_or_else(String::new, |error| {
                error.error_description.as_ref().map_or_else(
                    || format!(": {}", error.error),
                    |description| format!(": {} ({description})", error.error),
                )
            });
            let message = format!("boat answered {status}{detail}");
            return Err(
                if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::REQUEST_TIMEOUT
                {
                    TokenError::Throttled(message, retry_after)
                } else if status.is_server_error() {
                    TokenError::Unknown(message)
                } else if error.is_some_and(|error| error.error == "invalid_grant") {
                    TokenError::Rejected(message)
                } else {
                    TokenError::Failed(message)
                },
            );
        }
        let answer: TokenResponse = response
            .json()
            .await
            // The answer was cut off or garbled after a success: boat may have rotated the tokens.
            .map_err(|error| {
                TokenError::Unknown(format!("boat's answer did not arrive whole: {error}"))
            })?;
        // boat says an hour; assume that when it does not say.
        let lifetime = answer
            .expires_in
            .unwrap_or(3600)
            .max(0)
            .saturating_mul(1000);
        let margin = i64::try_from(REFRESH_MARGIN.as_millis())
            .unwrap_or(i64::MAX)
            .min(lifetime / 2);
        let now = now_millis();
        Ok((
            Tokens {
                access_token: answer.access_token,
                refresh_token: answer.refresh_token,
                expires_at: now.saturating_add(lifetime),
                refresh_at: now.saturating_add(lifetime - margin),
                token_endpoint: endpoint.to_owned(),
                revocation_endpoint: None,
                issuer: client.issuer.clone(),
                client_id: client.id.clone(),
            },
            answer.scope,
        ))
    }
}

fn add_client(form: &mut Vec<(&'static str, String)>, client: &Client) {
    form.push(("client_id", client.id.clone()));
    if let Some(secret) = &client.secret {
        form.push(("client_secret", secret.clone()));
    }
}

/// The scopes Tuttofare needs that `granted` lacks. boat leaves `scope` out only when it granted
/// everything asked for.
fn missing_scopes(granted: Option<&str>) -> Vec<&'static str> {
    let Some(granted) = granted else {
        return Vec::new();
    };
    let granted: Vec<&str> = granted.split_whitespace().collect();
    SCOPES
        .iter()
        .copied()
        .filter(|scope| {
            // `sandbox.delete` covers `sandbox.delete-own`.
            let covered = granted.contains(scope)
                || (*scope == "sandbox.delete-own" && granted.contains(&"sandbox.delete"));
            !covered
        })
        .collect()
}

/// The current access token while a renewal is not possible, until it expires.
fn usable(tokens: Tokens, reason: &str) -> Result<String, ProviderError> {
    if now_millis() < tokens.expires_at {
        Ok(tokens.access_token)
    } else {
        Err(ProviderError::Unavailable(NAME, reason.to_owned()))
    }
}

fn signed_out() -> ProviderError {
    ProviderError::Unavailable(NAME, "connect boat.dev in Settings, Computers".to_owned())
}

fn stored(error: &crate::error::ApiError) -> ProviderError {
    ProviderError::Failed(format!("could not read the boat sign-in: {error}"))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// How an attempt at a renewal ended: `None` when it succeeded.
    fn outcome() -> impl Strategy<Value = Option<TokenError>> {
        let message = || Just(String::new());
        // Mostly lost answers and throttling, the outcomes that lead to resending.
        prop_oneof![
            1 => Just(()).prop_map(|()| None),
            1 => message().prop_map(|message| Some(TokenError::Rejected(message))),
            1 => message().prop_map(|message| Some(TokenError::Failed(message))),
            4 => message().prop_map(|message| Some(TokenError::Unknown(message))),
            // Up to a minute, or anything boat might send.
            4 => (
                message(),
                prop::option::of(prop_oneof![0..=60_u64, any::<u64>()])
            )
                .prop_map(|(message, after)| {
                    Some(TokenError::Throttled(message, after.map(Duration::from_secs)))
                }),
        ]
    }

    proptest! {
        /// Renewals whose answers come back as `outcomes`, each taking `took` (at most its timeout).
        #[test]
        fn resends_only_lost_answers_inside_the_window(
            outcomes in prop::collection::vec((outcome(), 0..=15_000_u64), 1..40),
        ) {
            let start = Instant::now();
            let deadline = start + RESEND_WINDOW;
            let mut resend = Resend::starting(start);
            let (mut now, mut timeout, mut lost) = (start, TIMEOUT, false);
            for (error, took) in outcomes {
                now += Duration::from_millis(took).min(timeout);
                lost |= matches!(error, Some(TokenError::Unknown(_)));
                let next = resend.after(error.as_ref(), now);
                // Only an answer that may have been lost is worth sending again, or throttling
                // once one was: anything else is boat's final word.
                let worth_it = match &error {
                    Some(TokenError::Unknown(_)) => true,
                    Some(TokenError::Throttled(..)) => lost,
                    _ => false,
                };
                if !worth_it {
                    prop_assert_eq!(next, None);
                    break;
                }
                // A lost answer is resent whenever a resend can still finish in time.
                if matches!(error, Some(TokenError::Unknown(_))) && now + RESEND_AFTER < deadline {
                    prop_assert!(next.is_some(), "gave up on a lost answer with time left");
                }
                let Some(next) = next else { break };
                prop_assert!(next.wait >= RESEND_AFTER);
                if let Some(TokenError::Throttled(_, Some(after))) = &error {
                    prop_assert!(next.wait >= *after, "resent before Retry-After");
                }
                prop_assert!(!next.timeout.is_zero() && next.timeout <= TIMEOUT);
                prop_assert!(
                    now + next.wait + next.timeout <= deadline,
                    "a resend could reach boat after its minute"
                );
                now += next.wait;
                timeout = next.timeout;
            }
        }
    }

    #[test]
    fn tokens_belong_to_their_issuer_and_client() {
        let client = Client {
            id: "boatapp_a".into(),
            secret: Some("secret".into()),
            issuer: "https://boat.dev".into(),
        };
        let tokens = Tokens {
            access_token: "boat_x".into(),
            refresh_token: Some("boatrt_x".into()),
            expires_at: 0,
            refresh_at: 0,
            token_endpoint: "https://boat.dev/api/box/oauth2/token".into(),
            revocation_endpoint: None,
            issuer: "https://boat.dev/".into(),
            client_id: "boatapp_a".into(),
        };
        assert!(tokens.belong_to(&client));
        let other_client = Client {
            id: "boatapp_b".into(),
            ..client.clone()
        };
        assert!(!tokens.belong_to(&other_client));
        let other_issuer = Client {
            issuer: "https://evil.test".into(),
            ..client
        };
        assert!(!tokens.belong_to(&other_issuer));
    }

    #[test]
    fn finds_missing_scopes() {
        let none: [&str; 0] = [];
        assert_eq!(missing_scopes(None), none);
        assert_eq!(missing_scopes(Some(&SCOPES.join(" "))), none);
        let broader = SCOPES
            .join(" ")
            .replace("sandbox.delete-own", "sandbox.delete");
        assert_eq!(missing_scopes(Some(&broader)), none);
        let fewer = SCOPES.join(" ").replace("exec ", "");
        assert_eq!(missing_scopes(Some(&fewer)), ["exec"]);
    }
}
