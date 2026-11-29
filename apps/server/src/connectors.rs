//! Connectors: MCP servers a person connects once and turns on for some of their agents.
//!
//! pi speaks MCP itself (streamable HTTP), but it never sees a connector's credentials. Each launch
//! writes `~/.pi/agent/mcp.json` with one entry per connector the agent uses, pointing at
//! Tuttofare's own endpoint `/api/v1/mcp/{id}` ([`proxy`]) and authenticated with a token that
//! lives only as long as that process. Tuttofare forwards each request to the real server with the
//! connector's credentials:
//!
//! - **Headers:** fixed headers, such as `Authorization: Bearer …` or `X-API-Key: …`.
//! - **OAuth:** the person signs in from the browser ([`oauth`]); Tuttofare keeps the tokens and
//!   refreshes them, so running agents never need a restart for it.
//!
//! Credentials are encrypted like secrets, with the space and connector bound as associated data.

mod agent_tools;
mod catalog;
mod mcp;
mod oauth;
mod proxy;
mod routes;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use utoipa::ToSchema;

pub(crate) use agent_tools::{AddParams, add_connector, search_connectors, use_connector};
pub use catalog::{CatalogEntry, CatalogInput, InputFormat};
pub use proxy::router as proxy_router;
pub use routes::router;

use crate::auth::CurrentUser;
use crate::auth::{hash_token, new_token};
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::secrets::Cipher;
use crate::time::now_millis;

/// The variable pi reads the agent's token for [`proxy`] from.
pub const TOKEN_ENV_VAR: &str = "TUTTOFARE_MCP_TOKEN";
const MAX_HEADERS: usize = 20;
/// Refresh an OAuth access token this long before it expires.
const REFRESH_MARGIN_MS: i64 = 60_000;
/// Headers Tuttofare sets itself on requests to the server.
const RESERVED_HEADERS: &[&str] = &[
    "accept",
    "connection",
    "content-length",
    "content-type",
    "host",
    "last-event-id",
    "mcp-protocol-version",
    "mcp-session-id",
    "transfer-encoding",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    /// The server needs no credentials.
    None,
    /// Fixed headers go with every request.
    Headers,
    /// The person signs in; Tuttofare keeps and refreshes the tokens.
    #[serde(rename = "oauth")]
    OAuth,
}

impl AuthKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Headers => "headers",
            Self::OAuth => "oauth",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "headers" => Self::Headers,
            "oauth" => Self::OAuth,
            _ => Self::None,
        }
    }
}

/// How the server's tools reach the model (pi's `exposure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Exposure {
    /// The model calls tools from short scripts and finds them by searching. Suits most servers.
    #[default]
    Codemode,
    /// Tools are declared once the model finds them with `tool_search`. Suits large servers.
    Deferred,
    /// Every tool is declared to the model up front. Suits a few tools used often.
    Direct,
}

impl Exposure {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Codemode => "codemode",
            Self::Deferred => "deferred",
            Self::Direct => "direct",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "deferred" => Self::Deferred,
            "direct" => Self::Direct,
            _ => Self::Codemode,
        }
    }
}

/// An MCP server. Header values, client secrets and tokens are never returned.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Connector {
    pub id: String,
    /// The server name agents see: its tools are named `mcp__<slug>__<tool>`.
    pub slug: String,
    pub name: String,
    /// The streamable HTTP endpoint, such as `https://mcp.example.com/mcp`.
    pub url: String,
    /// What the server offers, in a sentence, for the agent.
    pub description: String,
    pub exposure: Exposure,
    pub auth_kind: AuthKind,
    /// Headers sent with every request (values stay hidden).
    pub header_names: Vec<String>,
    /// OAuth: a client registered by hand. Without one Tuttofare registers itself.
    pub oauth_client_id: Option<String>,
    pub has_oauth_client_secret: bool,
    /// OAuth: scopes to ask for, space-separated. Without them the server's advertised scopes are used.
    pub oauth_scope: Option<String>,
    /// Whether agents can use it now: an OAuth connector needs a sign-in, others are always ready.
    pub ready: bool,
    /// OAuth: when the person last signed in.
    pub oauth_authorized_at: Option<i64>,
    /// Why the last attempt to authenticate failed.
    pub auth_error: Option<String>,
    /// The catalog entry it was installed from, if any.
    pub catalog_id: Option<String>,
    /// The version of that entry when it was installed.
    pub catalog_version: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct Row {
    id: String,
    space_id: String,
    slug: String,
    name: String,
    url: String,
    description: String,
    exposure: String,
    auth_kind: String,
    header_names: String,
    oauth_client_id: Option<String>,
    oauth_scope: Option<String>,
    oauth_authorized_at: Option<i64>,
    credentials_ciphertext: Option<String>,
    auth_error: Option<String>,
    catalog_id: Option<String>,
    catalog_version: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

macro_rules! columns {
    () => {
        "id, space_id, slug, name, url, description, exposure, auth_kind, header_names, \
         oauth_client_id, oauth_scope, oauth_authorized_at, credentials_ciphertext, auth_error, \
         catalog_id, catalog_version, created_at, updated_at"
    };
}

impl Row {
    fn auth_kind(&self) -> AuthKind {
        AuthKind::parse(&self.auth_kind)
    }

    /// Whether agents can use it now: an OAuth connector needs a sign-in, others are always ready.
    fn ready(&self) -> bool {
        self.auth_kind() != AuthKind::OAuth || self.oauth_authorized_at.is_some()
    }

    fn view(&self, cipher: &Cipher) -> Connector {
        let auth_kind = self.auth_kind();
        Connector {
            id: self.id.clone(),
            slug: self.slug.clone(),
            name: self.name.clone(),
            url: self.url.clone(),
            description: self.description.clone(),
            exposure: Exposure::parse(&self.exposure),
            auth_kind,
            header_names: serde_json::from_str(&self.header_names).unwrap_or_default(),
            oauth_client_id: self.oauth_client_id.clone(),
            has_oauth_client_secret: self.credentials(cipher).client_secret.is_some(),
            oauth_scope: self.oauth_scope.clone(),
            ready: self.ready(),
            oauth_authorized_at: self.oauth_authorized_at,
            auth_error: self.auth_error.clone(),
            catalog_id: self.catalog_id.clone(),
            catalog_version: self.catalog_version,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    /// The decrypted credentials; empty when there are none or they no longer decrypt.
    fn credentials(&self, cipher: &Cipher) -> Credentials {
        let Some(stored) = self.credentials_ciphertext.as_deref() else {
            return Credentials::default();
        };
        let decoded = cipher
            .decrypt(&credentials_aad(&self.space_id, &self.id), stored)
            .and_then(|text| serde_json::from_str(&text).ok());
        decoded.unwrap_or_else(|| {
            tracing::warn!(connector = %self.id, "connector credentials do not decrypt with this server key");
            Credentials::default()
        })
    }

    fn set_credentials(&mut self, cipher: &Cipher, credentials: &Credentials) {
        self.header_names = Value::from(
            credentials
                .headers
                .iter()
                .map(|header| header.name.clone())
                .collect::<Vec<_>>(),
        )
        .to_string();
        self.credentials_ciphertext = (!credentials.is_empty()).then(|| {
            let text = serde_json::to_string(credentials).unwrap_or_default();
            cipher.encrypt(&credentials_aad(&self.space_id, &self.id), &text)
        });
    }
}

fn credentials_aad(space_id: &str, id: &str) -> String {
    format!("connector:{space_id}:{id}")
}

/// What is stored encrypted for a connector.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Credentials {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    headers: Vec<Header>,
    /// The secret of a client registered by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
    /// The client Tuttofare registered with the authorization server, reused for later sign-ins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registration: Option<oauth::Registration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tokens: Option<oauth::Tokens>,
}

impl Credentials {
    const fn is_empty(&self) -> bool {
        self.headers.is_empty()
            && self.client_secret.is_none()
            && self.registration.is_none()
            && self.tokens.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Header {
    pub name: String,
    pub value: String,
}

/// A header to send. Without a `value`, an existing header of that name keeps its value.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct HeaderInput {
    pub name: String,
    pub value: Option<String>,
}

// --- Validation -------------------------------------------------------------------------------

fn validate_slug(slug: &str) -> ApiResult<String> {
    let slug = slug.trim().to_owned();
    let valid = (1..=40).contains(&slug.len())
        && slug.starts_with(|c: char| c.is_ascii_lowercase())
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if valid {
        Ok(slug)
    } else {
        Err(ApiError::BadRequest(
            "invalid_connector_id",
            "Use 1 to 40 lower-case letters, digits and -, starting with a letter, such as `github`."
                .into(),
        ))
    }
}

/// A slug from a name: `My GitHub` becomes `my-github`.
fn slug_from(name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
    let slug: String = slug.chars().take(40).collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "mcp".to_owned()
    } else {
        slug.to_owned()
    }
}

fn validate_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiError::BadRequest(
            "invalid_connector_name",
            "Enter a name of 1 to 100 characters.".into(),
        ));
    }
    Ok(name.to_owned())
}

fn validate_description(description: &str) -> ApiResult<String> {
    let description = description.trim();
    if description.chars().count() > 500 {
        return Err(ApiError::BadRequest(
            "invalid_connector_description",
            "Keep the description under 500 characters.".into(),
        ));
    }
    Ok(description.to_owned())
}

fn validate_url(url: &str) -> ApiResult<String> {
    let url = url.trim();
    match reqwest::Url::parse(url) {
        Ok(parsed)
            if matches!(parsed.scheme(), "http" | "https")
                && parsed.host().is_some()
                && parsed.fragment().is_none() =>
        {
            Ok(url.to_owned())
        }
        _ => Err(ApiError::BadRequest(
            "invalid_connector_url",
            "Enter the server's streamable HTTP URL, such as https://mcp.example.com/mcp.".into(),
        )),
    }
}

fn validate_scope(scope: Option<&str>) -> ApiResult<Option<String>> {
    let Some(scope) = scope.map(str::trim).filter(|scope| !scope.is_empty()) else {
        return Ok(None);
    };
    if scope.len() > 1000
        || scope
            .chars()
            .any(|c| c.is_control() || c == '"' || c == '\\')
    {
        return Err(ApiError::BadRequest(
            "invalid_oauth_scope",
            "Enter scopes separated by spaces.".into(),
        ));
    }
    Ok(Some(scope.split_whitespace().collect::<Vec<_>>().join(" ")))
}

fn validate_client_id(client_id: Option<&str>) -> ApiResult<Option<String>> {
    let Some(client_id) = client_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    if client_id.len() > 500 || client_id.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "invalid_oauth_client_id",
            "That is not a client ID.".into(),
        ));
    }
    Ok(Some(client_id.to_owned()))
}

/// The headers to store: `input` in order, where a header without a value keeps the value it has
/// in `existing`.
fn merge_headers(input: &[HeaderInput], existing: &[Header]) -> ApiResult<Vec<Header>> {
    if input.len() > MAX_HEADERS {
        return Err(ApiError::BadRequest(
            "too_many_headers",
            format!("Send at most {MAX_HEADERS} headers."),
        ));
    }
    let mut headers: Vec<Header> = Vec::new();
    for header in input {
        let name = header.name.trim();
        if reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_err() {
            return Err(ApiError::BadRequest(
                "invalid_header_name",
                format!("`{name}` is not a header name."),
            ));
        }
        if RESERVED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
            return Err(ApiError::BadRequest(
                "reserved_header",
                format!("Tuttofare sets {name} itself."),
            ));
        }
        if headers.iter().any(|h| h.name.eq_ignore_ascii_case(name)) {
            return Err(ApiError::BadRequest(
                "duplicate_header",
                format!("{name} is listed twice."),
            ));
        }
        let value = match &header.value {
            Some(value) => value.trim().to_owned(),
            None => existing
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(name))
                .map(|h| h.value.clone())
                .ok_or_else(|| {
                    ApiError::BadRequest(
                        "missing_header_value",
                        format!("Enter a value for {name}."),
                    )
                })?,
        };
        if value.is_empty() || reqwest::header::HeaderValue::from_str(&value).is_err() {
            return Err(ApiError::BadRequest(
                "invalid_header_value",
                format!("Enter a value for {name} on one line."),
            ));
        }
        headers.push(Header {
            name: name.to_owned(),
            value,
        });
    }
    Ok(headers)
}

// --- Repository -------------------------------------------------------------------------------

async fn rows(db: &Db, space_id: &str) -> ApiResult<Vec<Row>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM connectors WHERE space_id = $1 ORDER BY name"
    ))
    .bind(space_id)
    .fetch_all(db.pool())
    .await?)
}

async fn get(db: &Db, id: &str) -> ApiResult<Option<Row>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM connectors WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db.pool())
    .await?)
}

/// The connector if the signed-in person belongs to its space; with `manage`, only if they own
/// it. Connectors of other spaces are reported as not found.
async fn get_for(db: &Db, current: &CurrentUser, id: &str, manage: bool) -> ApiResult<Row> {
    let row = get(db, id).await?.ok_or(ApiError::NotFound)?;
    if manage {
        crate::spaces::require_owner(db, current, &row.space_id).await?;
    } else {
        crate::spaces::require_member(db, current, &row.space_id).await?;
    }
    Ok(row)
}

/// The connectors an agent uses.
async fn rows_for_agent(db: &Db, agent_id: &str) -> ApiResult<Vec<Row>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM connectors WHERE id IN \
         (SELECT connector_id FROM agent_connectors WHERE agent_id = $1) ORDER BY slug"
    ))
    .bind(agent_id)
    .fetch_all(db.pool())
    .await?)
}

async fn save(db: &Db, row: &Row, insert: bool) -> ApiResult<()> {
    let sql = if insert {
        "INSERT INTO connectors (id, space_id, slug, name, url, description, exposure, auth_kind, \
         header_names, oauth_client_id, oauth_scope, oauth_authorized_at, credentials_ciphertext, \
         auth_error, created_at, updated_at, catalog_id, catalog_version) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)"
    } else {
        "UPDATE connectors SET space_id = $2, slug = $3, name = $4, url = $5, description = $6, \
         exposure = $7, auth_kind = $8, header_names = $9, oauth_client_id = $10, oauth_scope = $11, \
         oauth_authorized_at = $12, credentials_ciphertext = $13, auth_error = $14, \
         created_at = $15, updated_at = $16, catalog_id = $17, catalog_version = $18 WHERE id = $1"
    };
    let result = sqlx::query(sql)
        .bind(&row.id)
        .bind(&row.space_id)
        .bind(&row.slug)
        .bind(&row.name)
        .bind(&row.url)
        .bind(&row.description)
        .bind(&row.exposure)
        .bind(&row.auth_kind)
        .bind(&row.header_names)
        .bind(&row.oauth_client_id)
        .bind(&row.oauth_scope)
        .bind(row.oauth_authorized_at)
        .bind(&row.credentials_ciphertext)
        .bind(&row.auth_error)
        .bind(row.created_at)
        .bind(row.updated_at)
        .bind(&row.catalog_id)
        .bind(row.catalog_version)
        .execute(db.pool())
        .await;
    match result {
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            Err(ApiError::Conflict(
                "connector_id_taken",
                format!("You already have a connector with the id `{}`.", row.slug),
            ))
        }
        other => other.map(|_| ()).map_err(Into::into),
    }
}

/// Saves only what authentication changes, so it never undoes an edit made meanwhile.
async fn save_auth(db: &Db, row: &Row) -> ApiResult<()> {
    sqlx::query(
        "UPDATE connectors SET oauth_authorized_at = $2, credentials_ciphertext = $3, \
         auth_error = $4 WHERE id = $1",
    )
    .bind(&row.id)
    .bind(row.oauth_authorized_at)
    .bind(&row.credentials_ciphertext)
    .bind(&row.auth_error)
    .execute(db.pool())
    .await?;
    Ok(())
}

async fn delete(db: &Db, id: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM connectors WHERE id = $1")
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// Ids of the agents that use the connector.
async fn agents_using(db: &Db, connector_id: &str) -> ApiResult<Vec<String>> {
    Ok(
        sqlx::query_scalar("SELECT agent_id FROM agent_connectors WHERE connector_id = $1")
            .bind(connector_id)
            .fetch_all(db.pool())
            .await?,
    )
}

async fn connector_ids_for_agent(db: &Db, agent_id: &str) -> ApiResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT connector_id FROM agent_connectors WHERE agent_id = $1 ORDER BY connector_id",
    )
    .bind(agent_id)
    .fetch_all(db.pool())
    .await?)
}

/// Turns the connector on for the agent, if it is not already. One row, so concurrent calls for
/// different connectors never drop each other's.
async fn add_agent_connector(db: &Db, agent_id: &str, connector_id: &str) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO agent_connectors (agent_id, connector_id, created_at) VALUES ($1, $2, $3) \
         ON CONFLICT (agent_id, connector_id) DO NOTHING",
    )
    .bind(agent_id)
    .bind(connector_id)
    .bind(now_millis())
    .execute(db.pool())
    .await?;
    Ok(())
}

/// Gives agent `to` the connectors agent `from` uses, such as a new sub-agent its parent's.
pub(crate) async fn copy_agent_connectors(db: &Db, from: &str, to: &str) -> ApiResult<()> {
    let ids = connector_ids_for_agent(db, from).await?;
    set_agent_connectors(db, to, &ids).await
}

async fn set_agent_connectors(db: &Db, agent_id: &str, connector_ids: &[String]) -> ApiResult<()> {
    let mut tx = db.pool().begin().await?;
    sqlx::query("DELETE FROM agent_connectors WHERE agent_id = $1")
        .bind(agent_id)
        .execute(&mut *tx)
        .await?;
    let now = now_millis();
    for connector_id in connector_ids {
        sqlx::query(
            "INSERT INTO agent_connectors (agent_id, connector_id, created_at) VALUES ($1, $2, $3)",
        )
        .bind(agent_id)
        .bind(connector_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

// --- Service ----------------------------------------------------------------------------------

/// Why Tuttofare could not authenticate to a connector.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AuthError {
    /// The person must sign in (again).
    #[error("{0}")]
    SignInRequired(String),
    /// Something else failed, such as the authorization server being unreachable.
    #[error("{0}")]
    Failed(String),
}

/// Connectors' credentials, OAuth sign-ins in progress, and the tokens agents reach [`proxy`] with.
#[derive(Clone)]
pub struct Connectors {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    cipher: Cipher,
    /// Where people open Tuttofare; OAuth redirects come back here.
    origin: String,
    /// Where pi reaches this server, such as `http://127.0.0.1:8787`. Set once the port is bound.
    local_url: OnceLock<String>,
    http: reqwest::Client,
    /// SHA-256 of an agent's token → agent id. One token per agent, replaced on each launch.
    agent_tokens: Mutex<HashMap<String, String>>,
    /// OAuth sign-ins waiting for the browser to come back, by `state`.
    flows: Mutex<HashMap<String, oauth::Flow>>,
    /// One refresh at a time per connector: servers that rotate refresh tokens accept each once.
    refreshing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The connector catalog, fetched on demand.
    catalog: catalog::Cache,
}

impl std::fmt::Debug for Connectors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connectors").finish_non_exhaustive()
    }
}

impl Connectors {
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new(db: Db, cipher: Cipher, origin: &str) -> reqwest::Result<Self> {
        let http = crate::runtime::http_client(None)?;
        Ok(Self {
            inner: Arc::new(Inner {
                db,
                cipher,
                origin: origin.trim_end_matches('/').to_owned(),
                local_url: OnceLock::new(),
                http,
                agent_tokens: Mutex::default(),
                flows: Mutex::default(),
                refreshing: Mutex::default(),
                catalog: catalog::Cache::default(),
            }),
        })
    }

    /// Where agents reach this server. Call once the listener is bound; an unspecified address
    /// (`0.0.0.0`, `::`) becomes loopback.
    pub fn set_local_addr(&self, addr: std::net::SocketAddr) {
        let ip = match addr.ip() {
            std::net::IpAddr::V4(ip) if ip.is_unspecified() => std::net::Ipv4Addr::LOCALHOST.into(),
            std::net::IpAddr::V6(ip) if ip.is_unspecified() => std::net::Ipv6Addr::LOCALHOST.into(),
            ip => ip,
        };
        let url = format!("http://{}", std::net::SocketAddr::new(ip, addr.port()));
        if self.inner.local_url.set(url).is_err() {
            tracing::debug!("the local address was already set");
        }
    }

    /// Where the connector catalog's `index.json` is fetched from. Call once; without it, or with
    /// an empty URL, the catalog is empty.
    pub fn set_catalog_url(&self, url: &str) {
        self.inner.catalog.set_url(url);
    }

    async fn catalog(&self) -> ApiResult<Arc<[catalog::Entry]>> {
        self.inner.catalog.entries(&self.inner.http).await
    }

    fn redirect_uri(&self) -> String {
        format!("{}{}", self.inner.origin, routes::CALLBACK_PATH)
    }

    fn client_metadata_url(&self) -> String {
        format!("{}{}", self.inner.origin, routes::CLIENT_METADATA_PATH)
    }

    /// The agent's `mcp.json`: one server per connector it uses, each reached through [`proxy`]
    /// with the token in [`TOKEN_ENV_VAR`] ([`Self::issue_agent_token`]). `None` when it uses no
    /// connectors, or when this server has no address for pi to reach yet.
    pub(crate) async fn mcp_config(&self, agent_id: &str) -> ApiResult<Option<Value>> {
        let rows = rows_for_agent(&self.inner.db, agent_id).await?;
        let Some(local_url) = self.inner.local_url.get() else {
            if !rows.is_empty() {
                tracing::warn!(agent = %agent_id, "no local address yet; connectors are left out");
            }
            return Ok(None);
        };
        if rows.is_empty() {
            return Ok(None);
        }
        let mut servers = serde_json::Map::new();
        for row in &rows {
            let description = if row.description.is_empty() {
                &row.name
            } else {
                &row.description
            };
            let server = json!({
                "url": format!("{local_url}{}{}", proxy::PREFIX, row.id),
                "headers": {"Authorization": format!("Bearer ${{{TOKEN_ENV_VAR}}}")},
                "exposure": row.exposure,
                "description": description,
            });
            servers.insert(row.slug.clone(), server);
        }
        Ok(Some(json!({"mcpServers": servers})))
    }

    /// A new token for the agent's process, replacing the one before.
    #[must_use]
    pub fn issue_agent_token(&self, agent_id: &str) -> String {
        let token = new_token();
        let mut tokens = lock(&self.inner.agent_tokens);
        tokens.retain(|_, agent| agent != agent_id);
        tokens.insert(hash_token(&token), agent_id.to_owned());
        token
    }

    pub(crate) fn revoke_agent(&self, agent_id: &str) {
        lock(&self.inner.agent_tokens).retain(|_, agent| agent != agent_id);
    }

    fn agent_for_token(&self, token: &str) -> Option<String> {
        lock(&self.inner.agent_tokens)
            .get(&hash_token(token))
            .cloned()
    }

    /// The headers that authenticate a request to the connector's server. An OAuth access token
    /// close to expiring, or any when `force_refresh`, is refreshed first.
    async fn auth_headers(
        &self,
        row: &Row,
        force_refresh: bool,
    ) -> Result<Vec<(String, String)>, AuthError> {
        let credentials = row.credentials(&self.inner.cipher);
        match row.auth_kind() {
            AuthKind::None => Ok(Vec::new()),
            AuthKind::Headers => Ok(credentials
                .headers
                .into_iter()
                .map(|header| (header.name, header.value))
                .collect()),
            AuthKind::OAuth => {
                let Some(tokens) = credentials.tokens else {
                    return Err(AuthError::SignInRequired(format!(
                        "Sign in to {} in Tuttofare's Connectors first.",
                        row.name
                    )));
                };
                let stale = tokens
                    .expires_at
                    .is_some_and(|at| at - REFRESH_MARGIN_MS <= now_millis());
                let access_token = if force_refresh || stale {
                    self.refresh(&row.id, &tokens.access_token).await?
                } else {
                    tokens.access_token
                };
                Ok(vec![(
                    "Authorization".to_owned(),
                    format!("Bearer {access_token}"),
                )])
            }
        }
    }

    /// Refreshes the connector's OAuth tokens unless another caller already replaced `seen`, and
    /// returns the access token to use.
    async fn refresh(&self, connector_id: &str, seen: &str) -> Result<String, AuthError> {
        let gate = Arc::clone(
            lock(&self.inner.refreshing)
                .entry(connector_id.to_owned())
                .or_default(),
        );
        let _guard = gate.lock().await;
        let failed = |error: ApiError| AuthError::Failed(error.to_string());
        let mut row = get(&self.inner.db, connector_id)
            .await
            .map_err(failed)?
            .ok_or_else(|| AuthError::Failed("the connector no longer exists".into()))?;
        let mut credentials = row.credentials(&self.inner.cipher);
        let Some(tokens) = credentials.tokens.clone() else {
            return Err(AuthError::SignInRequired(format!(
                "Sign in to {} in Tuttofare's Connectors again.",
                row.name
            )));
        };
        if tokens.access_token != seen {
            return Ok(tokens.access_token);
        }
        match oauth::refresh(&self.inner.http, &tokens).await {
            Ok(fresh) => {
                let access_token = fresh.access_token.clone();
                credentials.tokens = Some(fresh);
                row.set_credentials(&self.inner.cipher, &credentials);
                row.auth_error = None;
                save_auth(&self.inner.db, &row).await.map_err(failed)?;
                Ok(access_token)
            }
            Err(oauth::TokenError::Rejected(reason)) => {
                let message = format!("{} needs a new sign-in: {reason}", row.name);
                credentials.tokens = None;
                row.set_credentials(&self.inner.cipher, &credentials);
                row.oauth_authorized_at = None;
                row.auth_error = Some(message.clone());
                save_auth(&self.inner.db, &row).await.map_err(failed)?;
                Err(AuthError::SignInRequired(message))
            }
            Err(oauth::TokenError::Failed(reason)) => {
                let message = format!("Could not refresh the sign-in to {}: {reason}", row.name);
                row.auth_error = Some(message.clone());
                save_auth(&self.inner.db, &row).await.map_err(failed)?;
                Err(AuthError::Failed(message))
            }
        }
    }

    /// Records that the server refused the connector's credentials.
    async fn mark_refused(&self, row: &Row) {
        let mut row = row.clone();
        row.auth_error = Some(match row.auth_kind() {
            AuthKind::OAuth => format!("{} refused the sign-in. Sign in again.", row.name),
            AuthKind::Headers => format!("{} refused the headers. Check their values.", row.name),
            AuthKind::None => format!("{} asks for credentials.", row.name),
        });
        if let Err(error) = save_auth(&self.inner.db, &row).await {
            tracing::warn!(connector = %row.id, %error, "could not record an auth failure");
        }
    }

    /// Connects to the server as an agent would and lists its tools.
    async fn check(&self, row: &Row) -> ApiResult<Vec<mcp::Tool>> {
        let (http, url) = (&self.inner.http, row.url.as_str());
        self.authorized(row, |headers| async move {
            mcp::list_tools(http, url, &headers).await
        })
        .await
    }

    /// Calls one of the connector's tools for a watch trigger of an agent of `space_id`.
    ///
    /// # Errors
    ///
    /// When the connector is not the space's, needs a sign-in, or the call fails.
    pub(crate) async fn call_tool(
        &self,
        space_id: &str,
        connector_id: &str,
        tool: &str,
        arguments: &Value,
    ) -> ApiResult<Value> {
        let row = get(&self.inner.db, connector_id)
            .await?
            .filter(|row| row.space_id == space_id)
            .ok_or_else(|| {
                ApiError::BadRequest(
                    "connector_not_found",
                    "The watch's connector no longer exists.".into(),
                )
            })?;
        let (http, url) = (&self.inner.http, row.url.as_str());
        self.authorized(&row, |headers| async move {
            mcp::call_tool(http, url, &headers, tool, arguments).await
        })
        .await
    }

    /// Runs `request` with the connector's credentials. When an OAuth server refuses them, the
    /// tokens are refreshed and it runs once more.
    async fn authorized<T, F, Fut>(&self, row: &Row, request: F) -> ApiResult<T>
    where
        F: Fn(Vec<(String, String)>) -> Fut,
        Fut: Future<Output = Result<T, mcp::Error>>,
    {
        let unreachable = |message: String| ApiError::BadRequest("connector_unreachable", message);
        for attempt in 0..2 {
            let headers =
                self.auth_headers(row, attempt > 0)
                    .await
                    .map_err(|error| match error {
                        AuthError::SignInRequired(message) => {
                            ApiError::BadRequest("connector_sign_in_required", message)
                        }
                        AuthError::Failed(message) => unreachable(message),
                    })?;
            match request(headers).await {
                Ok(answer) => {
                    if row.auth_error.is_some() {
                        let mut row = row.clone();
                        row.auth_error = None;
                        save_auth(&self.inner.db, &row).await?;
                    }
                    return Ok(answer);
                }
                Err(mcp::Error::Unauthorized)
                    if attempt == 0 && row.auth_kind() == AuthKind::OAuth => {}
                Err(mcp::Error::Unauthorized) => {
                    self.mark_refused(row).await;
                    return Err(ApiError::BadRequest(
                        "connector_unauthorized",
                        match row.auth_kind() {
                            AuthKind::OAuth => {
                                format!("{} refused the sign-in. Sign in again.", row.name)
                            }
                            AuthKind::Headers => {
                                format!("{} refused the headers. Check their values.", row.name)
                            }
                            AuthKind::None => format!(
                                "{} asks for credentials. Add headers or sign in with OAuth.",
                                row.name
                            ),
                        },
                    ));
                }
                Err(mcp::Error::Other(message)) => return Err(unreachable(message)),
            }
        }
        Err(unreachable(format!("{} refused the sign-in.", row.name)))
    }
}

/// The id of the connector an agent uses under `slug` (its tools are `mcp__<slug>__…`).
pub(crate) async fn agent_connector_id(
    db: &Db,
    agent_id: &str,
    slug: &str,
) -> ApiResult<Option<String>> {
    Ok(rows_for_agent(db, agent_id)
        .await?
        .into_iter()
        .find(|row| row.slug == slug)
        .map(|row| row.id))
}

/// Whether the agent uses the connector.
pub(crate) async fn agent_uses(db: &Db, agent_id: &str, connector_id: &str) -> ApiResult<bool> {
    Ok(rows_for_agent(db, agent_id)
        .await?
        .iter()
        .any(|row| row.id == connector_id))
}

/// Whether `space_id` has the connector.
pub(crate) async fn owns(db: &Db, space_id: &str, id: &str) -> ApiResult<bool> {
    Ok(get(db, id)
        .await?
        .is_some_and(|row| row.space_id == space_id))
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
    fn validates_input() {
        assert_eq!(validate_slug(" github ").unwrap(), "github");
        for bad in ["", "GitHub", "1x", "a_b", "a b"] {
            assert!(validate_slug(bad).is_err(), "{bad}");
        }
        assert_eq!(slug_from("My GitHub (work)"), "my-github-work");
        assert_eq!(slug_from("42 Linear"), "linear");
        assert_eq!(slug_from("!!!"), "mcp");
        assert!(validate_url("https://mcp.example.com/mcp").is_ok());
        assert!(validate_url("https://mcp.example.com/mcp#x").is_err());
        assert!(validate_url("ftp://x").is_err());
        assert_eq!(
            validate_scope(Some("  read   write ")).unwrap().as_deref(),
            Some("read write")
        );
    }

    #[test]
    fn merges_headers() {
        let existing = vec![Header {
            name: "Authorization".into(),
            value: "Bearer old".into(),
        }];
        let merged = merge_headers(
            &[
                HeaderInput {
                    name: "authorization".into(),
                    value: None,
                },
                HeaderInput {
                    name: "X-Team".into(),
                    value: Some(" core ".into()),
                },
            ],
            &existing,
        )
        .unwrap();
        assert_eq!(merged[0].value, "Bearer old");
        assert_eq!(merged[1].value, "core");
        let missing = [HeaderInput {
            name: "X-New".into(),
            value: None,
        }];
        assert!(merge_headers(&missing, &existing).is_err());
        let reserved = [HeaderInput {
            name: "Mcp-Session-Id".into(),
            value: Some("x".into()),
        }];
        assert!(merge_headers(&reserved, &[]).is_err());
        let multiline = [HeaderInput {
            name: "X-A".into(),
            value: Some("a\nb".into()),
        }];
        assert!(merge_headers(&multiline, &[]).is_err());
    }

    #[test]
    fn credentials_round_trip_bound_to_the_row() {
        let cipher = Cipher::random();
        let mut row = Row {
            id: "c1".into(),
            space_id: "u1".into(),
            slug: "s".into(),
            name: "S".into(),
            url: "https://x".into(),
            description: String::new(),
            exposure: "codemode".into(),
            auth_kind: "headers".into(),
            header_names: "[]".into(),
            oauth_client_id: None,
            oauth_scope: None,
            oauth_authorized_at: None,
            credentials_ciphertext: None,
            auth_error: None,
            catalog_id: None,
            catalog_version: None,
            created_at: 0,
            updated_at: 0,
        };
        row.set_credentials(
            &cipher,
            &Credentials {
                headers: vec![Header {
                    name: "X-Key".into(),
                    value: "k".into(),
                }],
                ..Credentials::default()
            },
        );
        assert_eq!(row.header_names, r#"["X-Key"]"#);
        assert_eq!(row.credentials(&cipher).headers[0].value, "k");
        row.space_id = "u2".into();
        assert_eq!(row.credentials(&cipher).headers, Vec::<Header>::new());
    }
}
