//! Signing in to a connector with OAuth, as the MCP authorization spec describes.
//!
//! 1. **Discovery:** the server's protected resource metadata (RFC 9728) names its authorization
//!    server, found from the `WWW-Authenticate` challenge or the well-known URLs. The authorization
//!    server's metadata (RFC 8414 or `OpenID` discovery) gives its endpoints. Servers from before
//!    resource metadata existed are their own authorization server.
//! 2. **Client:** a client registered by hand when the person gave one; otherwise Tuttofare's
//!    client ID metadata document when the server accepts those and Tuttofare is on HTTPS;
//!    otherwise dynamic client registration (RFC 7591), kept for later sign-ins.
//! 3. **Authorization:** the browser goes to the authorization endpoint with PKCE (S256), `state`
//!    and the `resource` indicator (RFC 8707), and comes back to [`super::routes::CALLBACK_PATH`].
//! 4. **Tokens:** the code is exchanged for tokens, which [`refresh`] renews.

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::header::{ACCEPT, WWW_AUTHENTICATE};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{Connectors, Credentials, Row, get, lock, save_auth};
use crate::auth::new_token;
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

const TIMEOUT: Duration = Duration::from_secs(15);
/// How long a sign-in may take in the browser.
const FLOW_TTL: Duration = Duration::from_mins(15);
const CLIENT_NAME: &str = "Tuttofare";

/// How the client authenticates at the token endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ClientAuth {
    /// A public client: only `client_id` is sent.
    None,
    /// `client_secret_basic`.
    Basic,
    /// `client_secret_post`.
    Post,
}

/// An OAuth client to sign in with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Client {
    pub id: String,
    pub secret: Option<String>,
    pub auth: ClientAuth,
}

/// A client Tuttofare registered with an authorization server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Registration {
    pub issuer: String,
    pub redirect_uri: String,
    pub client: Client,
}

/// A connector's tokens and what renewing them takes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Epoch milliseconds; `None` when the server did not say.
    pub expires_at: Option<i64>,
    pub token_endpoint: String,
    pub client: Client,
    /// The `resource` the tokens are for: the server's URL.
    pub resource: String,
}

/// A sign-in waiting for the browser to come back.
#[derive(Debug)]
pub(super) struct Flow {
    /// The person who started the sign-in: only they can finish it.
    user_id: String,
    connector_id: String,
    /// The server URL when the sign-in began; tokens are bound to it.
    url: String,
    issuer: String,
    /// Whether the authorization server promised to send `iss` back (RFC 9207).
    expects_iss: bool,
    token_endpoint: String,
    resource: String,
    client: Client,
    verifier: String,
    redirect_uri: String,
    started: Instant,
}

/// What a token request ended with when it did not succeed.
#[derive(Debug)]
pub(super) enum TokenError {
    /// The authorization server refused: the person must sign in again.
    Rejected(String),
    /// Anything else, such as the server being unreachable.
    Failed(String),
}

#[derive(Debug, Deserialize)]
struct ResourceMetadata {
    resource: Option<String>,
    #[serde(default)]
    authorization_servers: Vec<String>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct ServerMetadata {
    issuer: Option<String>,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    code_challenge_methods_supported: Option<Vec<String>>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    #[serde(default)]
    client_id_metadata_document_supported: bool,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
}

#[derive(Debug)]
struct Discovery {
    issuer: String,
    metadata: ServerMetadata,
    resource: String,
    /// Scopes the server asked for or advertises.
    scope: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct ErrorResponse {
    error: String,
    error_description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RegistrationResponse {
    client_id: String,
    client_secret: Option<String>,
    token_endpoint_auth_method: Option<String>,
}

/// The query the authorization server sends the browser back with.
#[derive(Debug, Deserialize)]
pub(super) struct Callback {
    pub state: Option<String>,
    pub code: Option<String>,
    pub iss: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

// --- Starting ---------------------------------------------------------------------------------

/// Begins a sign-in and returns the URL to send the browser to.
pub(super) async fn start(connectors: &Connectors, user_id: &str, row: &Row) -> ApiResult<String> {
    let inner = &connectors.inner;
    let failed = |message: String| ApiError::BadRequest("oauth_discovery_failed", message);
    let discovery = discover(&inner.http, &row.url).await.map_err(failed)?;
    if let Some(methods) = &discovery.metadata.code_challenge_methods_supported
        && !methods.iter().any(|method| method == "S256")
    {
        return Err(failed(
            "The authorization server does not support PKCE with S256, which MCP requires.".into(),
        ));
    }
    let redirect_uri = connectors.redirect_uri();
    let mut credentials = row.credentials(&inner.cipher);
    let client =
        choose_client(connectors, row, &mut credentials, &discovery, &redirect_uri).await?;
    if credentials.registration.is_some() {
        // Keep a client Tuttofare registered, so the next sign-in reuses it.
        let mut row = row.clone();
        row.set_credentials(&inner.cipher, &credentials);
        save_auth(&inner.db, &row).await?;
    }

    let verifier = new_token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = new_token();
    let scope = row.oauth_scope.clone().or_else(|| discovery.scope.clone());
    let mut url =
        reqwest::Url::parse(&discovery.metadata.authorization_endpoint).map_err(|error| {
            failed(format!(
                "The authorization server's sign-in URL is not valid: {error}"
            ))
        })?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &client.id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("resource", &discovery.resource);
        if let Some(scope) = &scope {
            query.append_pair("scope", scope);
        }
    }
    let flow = Flow {
        user_id: user_id.to_owned(),
        connector_id: row.id.clone(),
        url: row.url.clone(),
        expects_iss: discovery
            .metadata
            .authorization_response_iss_parameter_supported,
        issuer: discovery.issuer,
        token_endpoint: discovery.metadata.token_endpoint,
        resource: discovery.resource,
        client,
        verifier,
        redirect_uri,
        started: Instant::now(),
    };
    {
        let mut flows = lock(&inner.flows);
        flows.retain(|_, flow| flow.started.elapsed() < FLOW_TTL);
        flows.insert(state, flow);
    }
    Ok(url.into())
}

async fn choose_client(
    connectors: &Connectors,
    row: &Row,
    credentials: &mut Credentials,
    discovery: &Discovery,
    redirect_uri: &str,
) -> ApiResult<Client> {
    let metadata = &discovery.metadata;
    if let Some(client_id) = &row.oauth_client_id {
        let auth = match &credentials.client_secret {
            None => ClientAuth::None,
            Some(_) => match &metadata.token_endpoint_auth_methods_supported {
                Some(methods)
                    if methods.iter().any(|m| m == "client_secret_post")
                        && !methods.iter().any(|m| m == "client_secret_basic") =>
                {
                    ClientAuth::Post
                }
                _ => ClientAuth::Basic,
            },
        };
        return Ok(Client {
            id: client_id.clone(),
            secret: credentials.client_secret.clone(),
            auth,
        });
    }
    if metadata.client_id_metadata_document_supported
        && connectors.inner.origin.starts_with("https://")
    {
        return Ok(Client {
            id: connectors.client_metadata_url(),
            secret: None,
            auth: ClientAuth::None,
        });
    }
    if let Some(registration) = &credentials.registration
        && registration.issuer == discovery.issuer
        && registration.redirect_uri == redirect_uri
    {
        return Ok(registration.client.clone());
    }
    let Some(endpoint) = &metadata.registration_endpoint else {
        return Err(ApiError::BadRequest(
            "oauth_client_required",
            format!(
                "{} does not let Tuttofare register itself. Register an OAuth client with the \
                 provider, with the redirect URL {redirect_uri}, and enter its client ID.",
                row.name
            ),
        ));
    };
    let client = register(
        &connectors.inner.http,
        endpoint,
        redirect_uri,
        &connectors.inner.origin,
    )
    .await
    .map_err(|message| ApiError::BadRequest("oauth_registration_failed", message))?;
    credentials.registration = Some(Registration {
        issuer: discovery.issuer.clone(),
        redirect_uri: redirect_uri.to_owned(),
        client: client.clone(),
    });
    Ok(client)
}

async fn register(
    http: &reqwest::Client,
    endpoint: &str,
    redirect_uri: &str,
    origin: &str,
) -> Result<Client, String> {
    let response = http
        .post(endpoint)
        .timeout(TIMEOUT)
        .json(&json!({
            "client_name": CLIENT_NAME,
            "client_uri": origin,
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        }))
        .send()
        .await
        .map_err(|e| format!("Could not reach the authorization server to register: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        let detail = response
            .json::<ErrorResponse>()
            .await
            .ok()
            .map_or_else(String::new, describe_error);
        return Err(format!(
            "The authorization server refused to register Tuttofare ({status}){detail}. \
             Register a client by hand and enter its client ID."
        ));
    }
    let registered: RegistrationResponse = response
        .json()
        .await
        .map_err(|e| format!("The authorization server's registration answer is not valid: {e}"))?;
    let auth = match (
        &registered.client_secret,
        registered.token_endpoint_auth_method.as_deref(),
    ) {
        (None, _) | (Some(_), Some("none")) => ClientAuth::None,
        (Some(_), Some("client_secret_post")) => ClientAuth::Post,
        (Some(_), _) => ClientAuth::Basic,
    };
    Ok(Client {
        id: registered.client_id,
        secret: registered.client_secret,
        auth,
    })
}

// --- Discovery --------------------------------------------------------------------------------

async fn discover(http: &reqwest::Client, server_url: &str) -> Result<Discovery, String> {
    let url = reqwest::Url::parse(server_url).map_err(|e| e.to_string())?;
    let origin = url.origin().ascii_serialization();
    let challenge = challenge(http, server_url).await;

    let mut candidates = Vec::new();
    if let Some(metadata_url) = challenge
        .as_ref()
        .and_then(|c| c.param("resource_metadata"))
    {
        candidates.push(metadata_url);
    }
    let path = url.path().trim_end_matches('/');
    if !path.is_empty() {
        candidates.push(format!(
            "{origin}/.well-known/oauth-protected-resource{path}"
        ));
    }
    candidates.push(format!("{origin}/.well-known/oauth-protected-resource"));
    let mut resource_metadata = None;
    for candidate in candidates {
        if let Some(found) = get_json::<ResourceMetadata>(http, &candidate).await {
            resource_metadata = Some(found);
            break;
        }
    }

    let challenge_scope = challenge.as_ref().and_then(|c| c.param("scope"));
    match resource_metadata {
        Some(resource) => {
            let issuer = resource
                .authorization_servers
                .first()
                .cloned()
                .ok_or_else(|| {
                    "The server's resource metadata names no authorization server.".to_owned()
                })?;
            let metadata = server_metadata(http, &issuer).await.ok_or_else(|| {
                format!("Could not read the metadata of the authorization server {issuer}.")
            })?;
            let scope = challenge_scope.or_else(|| {
                (!resource.scopes_supported.is_empty()).then(|| resource.scopes_supported.join(" "))
            });
            Ok(Discovery {
                issuer,
                metadata,
                resource: resource.resource.unwrap_or_else(|| server_url.to_owned()),
                scope,
            })
        }
        None if challenge.is_none() => Err(
            "The server did not ask for a sign-in and publishes no OAuth metadata. Choose \
             another kind of authentication."
                .to_owned(),
        ),
        // Before resource metadata (MCP 2025-03-26), the server's origin is the authorization
        // server, with default endpoints when it publishes no metadata.
        None => {
            let metadata = server_metadata(http, &origin)
                .await
                .unwrap_or_else(|| ServerMetadata {
                    issuer: Some(origin.clone()),
                    authorization_endpoint: format!("{origin}/authorize"),
                    token_endpoint: format!("{origin}/token"),
                    registration_endpoint: Some(format!("{origin}/register")),
                    code_challenge_methods_supported: None,
                    token_endpoint_auth_methods_supported: None,
                    client_id_metadata_document_supported: false,
                    authorization_response_iss_parameter_supported: false,
                });
            Ok(Discovery {
                issuer: origin,
                metadata,
                resource: server_url.to_owned(),
                scope: challenge_scope,
            })
        }
    }
}

/// A `WWW-Authenticate: Bearer …` challenge.
#[derive(Debug)]
struct Challenge(String);

impl Challenge {
    /// A parameter such as `resource_metadata="https://…"` or `scope=read`.
    fn param(&self, name: &str) -> Option<String> {
        let mut rest = self.0.as_str();
        while let Some(at) = rest.find(name) {
            let before = rest.get(..at).and_then(|s| s.chars().last());
            let after = rest.get(at + name.len()..)?.trim_start();
            rest = rest.get(at + name.len()..)?;
            let boundary = before.is_none_or(|c| c == ' ' || c == ',');
            let Some(value) = after.strip_prefix('=').map(str::trim_start) else {
                continue;
            };
            if !boundary {
                continue;
            }
            let value = value.strip_prefix('"').map_or_else(
                || value.split([',', ' ']).next().unwrap_or_default(),
                |quoted| quoted.split('"').next().unwrap_or_default(),
            );
            return (!value.is_empty()).then(|| value.to_owned());
        }
        None
    }
}

/// Asks the server to start a session without credentials. A server that needs a sign-in answers
/// 401 with a challenge.
async fn challenge(http: &reqwest::Client, server_url: &str) -> Option<Challenge> {
    let response = http
        .post(server_url)
        .timeout(TIMEOUT)
        .header(ACCEPT, "application/json, text/event-stream")
        .json(&super::mcp::initialize_request(0))
        .send()
        .await
        .ok()?;
    if response.status() != reqwest::StatusCode::UNAUTHORIZED {
        return None;
    }
    let header = response
        .headers()
        .get(WWW_AUTHENTICATE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    Some(Challenge(header.to_owned()))
}

async fn server_metadata(http: &reqwest::Client, issuer: &str) -> Option<ServerMetadata> {
    let url = reqwest::Url::parse(issuer).ok()?;
    let origin = url.origin().ascii_serialization();
    let path = url.path().trim_end_matches('/');
    let candidates = if path.is_empty() {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration"),
        ]
    } else {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server{path}"),
            format!("{origin}/.well-known/openid-configuration{path}"),
            format!("{origin}{path}/.well-known/openid-configuration"),
        ]
    };
    for candidate in candidates {
        if let Some(metadata) = get_json::<ServerMetadata>(http, &candidate).await {
            // RFC 8414 §3.3: metadata for another issuer must not be used.
            let same_issuer = metadata
                .issuer
                .as_deref()
                .is_none_or(|found| found.trim_end_matches('/') == issuer.trim_end_matches('/'));
            if same_issuer {
                return Some(metadata);
            }
            tracing::warn!(%candidate, "authorization server metadata names another issuer");
        }
    }
    None
}

async fn get_json<T: DeserializeOwned>(http: &reqwest::Client, url: &str) -> Option<T> {
    let response = http
        .get(url)
        .timeout(TIMEOUT)
        .header(ACCEPT, "application/json")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json().await.ok()
}

// --- Finishing --------------------------------------------------------------------------------

/// Completes a sign-in when the browser comes back. Returns the connector's id.
pub(super) async fn finish(
    connectors: &Connectors,
    user_id: &str,
    callback: Callback,
) -> Result<String, (Option<String>, String)> {
    let inner = &connectors.inner;
    let state = callback
        .state
        .ok_or_else(|| (None, "The sign-in came back without its state.".to_owned()))?;
    let flow = lock(&inner.flows)
        .remove(&state)
        .filter(|flow| flow.started.elapsed() < FLOW_TTL && flow.user_id == user_id)
        .ok_or_else(|| (None, "This sign-in expired. Start it again.".to_owned()))?;
    let id = Some(flow.connector_id.clone());
    if let Some(error) = callback.error {
        let detail = callback
            .error_description
            .map_or_else(String::new, |description| format!(": {description}"));
        return Err((
            id,
            format!("The authorization server said {error}{detail}."),
        ));
    }
    // RFC 9207: an `iss` from another server means the response is not from this sign-in.
    let iss_matches = callback.iss.as_deref().map_or(!flow.expects_iss, |iss| {
        iss.trim_end_matches('/') == flow.issuer.trim_end_matches('/')
    });
    if !iss_matches {
        return Err((id, "The sign-in came back from another server.".to_owned()));
    }
    let code = callback.code.ok_or_else(|| {
        (
            id.clone(),
            "The sign-in came back without a code.".to_owned(),
        )
    })?;

    let form = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("code", code),
        ("redirect_uri", flow.redirect_uri.clone()),
        ("code_verifier", flow.verifier.clone()),
        ("resource", flow.resource.clone()),
    ];
    let tokens = token_request(&inner.http, &flow.token_endpoint, &flow.client, form, None)
        .await
        .map_err(|error| match error {
            TokenError::Rejected(message) | TokenError::Failed(message) => (
                id.clone(),
                format!("Could not finish the sign-in: {message}"),
            ),
        })?;
    let mut row = get(&inner.db, &flow.connector_id)
        .await
        .map_err(|error| {
            tracing::error!(%error, "could not read the connector of a sign-in");
            (None, "The connector no longer exists.".to_owned())
        })?
        .ok_or_else(|| (None, "The connector no longer exists.".to_owned()))?;
    // Whoever started the sign-in may have lost the right to manage the space's connectors since.
    let still_owner = crate::spaces::role(&inner.db, user_id, &row.space_id)
        .await
        .map_err(|error| {
            tracing::error!(%error, "could not check a sign-in's space");
            (None, "Could not save the sign-in.".to_owned())
        })?
        == Some(crate::spaces::SpaceRole::Owner);
    if !still_owner {
        return Err((
            None,
            "Only owners of the space can sign in connectors.".to_owned(),
        ));
    }
    if row.url != flow.url {
        return Err((
            id,
            "The connector's URL changed during the sign-in. Sign in again.".to_owned(),
        ));
    }
    let mut credentials = row.credentials(&inner.cipher);
    credentials.tokens = Some(Tokens {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires_at: tokens.expires_at,
        token_endpoint: flow.token_endpoint,
        client: flow.client,
        resource: flow.resource,
    });
    row.set_credentials(&inner.cipher, &credentials);
    row.oauth_authorized_at = Some(now_millis());
    row.auth_error = None;
    save_auth(&inner.db, &row).await.map_err(|error| {
        tracing::error!(%error, "could not save a connector sign-in");
        (id, "Could not save the sign-in.".to_owned())
    })?;
    Ok(row.id)
}

/// Renews the tokens with the refresh token.
pub(super) async fn refresh(http: &reqwest::Client, tokens: &Tokens) -> Result<Tokens, TokenError> {
    let Some(refresh_token) = &tokens.refresh_token else {
        return Err(TokenError::Rejected("the sign-in expired".into()));
    };
    let form = vec![
        ("grant_type", "refresh_token".to_owned()),
        ("refresh_token", refresh_token.clone()),
        ("resource", tokens.resource.clone()),
    ];
    let fresh = token_request(
        http,
        &tokens.token_endpoint,
        &tokens.client,
        form,
        Some(refresh_token),
    )
    .await?;
    Ok(Tokens {
        access_token: fresh.access_token,
        refresh_token: fresh.refresh_token,
        expires_at: fresh.expires_at,
        ..tokens.clone()
    })
}

struct Issued {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: Option<i64>,
}

async fn token_request(
    http: &reqwest::Client,
    endpoint: &str,
    client: &Client,
    mut form: Vec<(&'static str, String)>,
    previous_refresh_token: Option<&String>,
) -> Result<Issued, TokenError> {
    let mut request = http
        .post(endpoint)
        .timeout(TIMEOUT)
        .header(ACCEPT, "application/json");
    match client.auth {
        ClientAuth::None => form.push(("client_id", client.id.clone())),
        ClientAuth::Post => {
            form.push(("client_id", client.id.clone()));
            form.push(("client_secret", client.secret.clone().unwrap_or_default()));
        }
        ClientAuth::Basic => {
            request = request.basic_auth(&client.id, client.secret.as_deref());
        }
    }
    let response = request.form(&form).send().await.map_err(|e| {
        TokenError::Failed(format!("could not reach the authorization server: {e}"))
    })?;
    let status = response.status();
    if !status.is_success() {
        let detail = response
            .json::<ErrorResponse>()
            .await
            .ok()
            .map_or_else(String::new, describe_error);
        let message = format!("the authorization server answered {status}{detail}");
        return Err(if status.is_client_error() {
            TokenError::Rejected(message)
        } else {
            TokenError::Failed(message)
        });
    }
    let tokens: TokenResponse = response
        .json()
        .await
        .map_err(|e| TokenError::Failed(format!("the token answer is not valid: {e}")))?;
    Ok(Issued {
        access_token: tokens.access_token,
        // A server that does not rotate refresh tokens leaves the old one in use.
        refresh_token: tokens
            .refresh_token
            .or_else(|| previous_refresh_token.cloned()),
        expires_at: tokens
            .expires_in
            .map(|seconds| now_millis().saturating_add(seconds.saturating_mul(1000))),
    })
}

fn describe_error(error: ErrorResponse) -> String {
    match error.error_description {
        Some(description) => format!(": {} ({description})", error.error),
        None => format!(": {}", error.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_challenges() {
        let challenge = Challenge(
            r#"Bearer error="invalid_token", resource_metadata="https://x.dev/.well-known/oauth-protected-resource/mcp", scope="read write""#.into(),
        );
        assert_eq!(
            challenge.param("resource_metadata").as_deref(),
            Some("https://x.dev/.well-known/oauth-protected-resource/mcp")
        );
        assert_eq!(challenge.param("scope").as_deref(), Some("read write"));
        assert_eq!(challenge.param("realm"), None);
        let bare = Challenge("Bearer scope=files:read, realm=\"x\"".into());
        assert_eq!(bare.param("scope").as_deref(), Some("files:read"));
        // `scope` inside another parameter's name is not `scope`.
        let tricky = Challenge("Bearer xscope=\"no\", scope=\"yes\"".into());
        assert_eq!(tricky.param("scope").as_deref(), Some("yes"));
    }
}
