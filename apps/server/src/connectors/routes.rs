use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Redirect;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::mcp::Tool;
use super::{AuthKind, CatalogEntry, Connector, Credentials, Exposure, HeaderInput, Row, oauth};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::db::Db;
use crate::error::{ApiError, ApiResult, Problem};
use crate::secrets::Cipher;
use crate::time::now_millis;

/// Where authorization servers send the browser back. Register this as the redirect URL.
pub(super) const CALLBACK_PATH: &str = "/api/v1/connectors/oauth/callback";
/// Tuttofare's OAuth client ID metadata document, used as its client ID where servers accept one.
pub(super) const CLIENT_METADATA_PATH: &str = "/api/v1/connectors/oauth/client.json";

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_connectors, create_connector))
        .routes(routes!(list_connector_catalog))
        .routes(routes!(install_connector))
        .routes(routes!(update_connector, delete_connector))
        .routes(routes!(check_connector))
        .routes(routes!(start_connector_sign_in))
        .routes(routes!(sign_out_connector))
        .routes(routes!(connector_oauth_callback))
        .routes(routes!(connector_oauth_client))
        .routes(routes!(get_agent_connectors, set_agent_connectors))
}

#[derive(Deserialize, ToSchema)]
pub(super) struct CreateConnectorRequest {
    pub name: String,
    /// The server name agents see. Derived from `name` when omitted. Cannot change later.
    pub slug: Option<String>,
    /// The streamable HTTP endpoint.
    pub url: String,
    pub description: Option<String>,
    pub exposure: Option<Exposure>,
    pub auth_kind: AuthKind,
    /// `headers`: what to send with every request.
    pub headers: Option<Vec<HeaderInput>>,
    /// `oauth`: a client registered by hand, when the server does not let Tuttofare register.
    pub oauth_client_id: Option<String>,
    pub oauth_client_secret: Option<String>,
    /// `oauth`: scopes to ask for, space-separated.
    pub oauth_scope: Option<String>,
}

/// Changes to a connector. Omitted fields keep their value; an empty `oauth_client_id`,
/// `oauth_client_secret` or `oauth_scope` removes it. Switching `auth_kind` drops the credentials
/// of the old kind, and changing the URL ends an OAuth sign-in.
#[derive(Deserialize, ToSchema)]
pub(super) struct UpdateConnectorRequest {
    pub name: Option<String>,
    pub url: Option<String>,
    pub description: Option<String>,
    pub exposure: Option<Exposure>,
    pub auth_kind: Option<AuthKind>,
    /// Replaces the headers. A header without a value keeps its current value.
    pub headers: Option<Vec<HeaderInput>>,
    pub oauth_client_id: Option<String>,
    pub oauth_client_secret: Option<String>,
    pub oauth_scope: Option<String>,
}

/// A connector to make from a catalog entry.
#[derive(Deserialize, ToSchema)]
pub(super) struct InstallConnectorRequest {
    /// The catalog entry's `id`.
    pub catalog_id: String,
    /// A value per input of the entry, by name. Omitted inputs take their default.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub inputs: serde_json::Map<String, Value>,
    /// The entry's name when omitted.
    pub name: Option<String>,
    /// The server name agents see. The entry's id when omitted. Cannot change later.
    pub slug: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct CheckConnectorResponse {
    pub tools: Vec<Tool>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct StartSignInResponse {
    /// Open this in the browser. The authorization server sends the person back to Tuttofare.
    pub authorization_url: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(super) struct AgentConnectors {
    pub connector_ids: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
    iss: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// The space's connectors.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/connectors",
    tag = "connectors",
    operation_id = "listConnectors",
    params(("space_id" = String, Path)),
    responses((status = OK, body = Vec<Connector>), (status = NOT_FOUND, body = Problem))
)]
async fn list_connectors(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Vec<Connector>>> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    let rows = super::rows(&state.db, &space_id).await?;
    Ok(Json(
        rows.iter().map(|row| row.view(&state.cipher)).collect(),
    ))
}

/// Adds an MCP server to the space. An OAuth connector is ready once an owner signs in; that
/// sign-in serves the whole space. Owners only.
#[utoipa::path(
    post,
    path = "/api/v1/spaces/{space_id}/connectors",
    tag = "connectors",
    operation_id = "createConnector",
    params(("space_id" = String, Path)),
    request_body = CreateConnectorRequest,
    responses(
        (status = CREATED, body = Connector),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The id is taken"),
    )
)]
async fn create_connector(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<CreateConnectorRequest>,
) -> ApiResult<(StatusCode, Json<Connector>)> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    let connector = insert(&state.db, &state.cipher, space_id, body, None).await?;
    Ok((StatusCode::CREATED, Json(connector)))
}

/// Makes a connector in `space_id`; `catalog` is the entry and version it comes from.
pub(super) async fn insert(
    db: &Db,
    cipher: &Cipher,
    space_id: String,
    body: CreateConnectorRequest,
    catalog: Option<(String, i64)>,
) -> ApiResult<Connector> {
    let name = super::validate_name(&body.name)?;
    let slug = super::validate_slug(&body.slug.unwrap_or_else(|| super::slug_from(&name)))?;
    let now = now_millis();
    let (catalog_id, catalog_version) = catalog.unzip();
    let mut row = Row {
        id: uuid::Uuid::now_v7().to_string(),
        space_id,
        slug,
        name,
        url: super::validate_url(&body.url)?,
        description: super::validate_description(body.description.as_deref().unwrap_or(""))?,
        exposure: body.exposure.unwrap_or_default().as_str().to_owned(),
        auth_kind: body.auth_kind.as_str().to_owned(),
        header_names: "[]".to_owned(),
        oauth_client_id: None,
        oauth_scope: None,
        oauth_authorized_at: None,
        credentials_ciphertext: None,
        auth_error: None,
        catalog_id,
        catalog_version,
        created_at: now,
        updated_at: now,
    };
    if body.auth_kind == AuthKind::Headers && body.headers.as_ref().is_none_or(Vec::is_empty) {
        return Err(ApiError::BadRequest(
            "missing_headers",
            "Add at least one header, such as Authorization.".into(),
        ));
    }
    let mut credentials = Credentials::default();
    apply_auth(
        &mut row,
        &mut credentials,
        AuthChanges {
            kind: None,
            headers: body.headers,
            client_id: body.oauth_client_id,
            client_secret: body.oauth_client_secret,
            scope: body.oauth_scope,
        },
    )?;
    row.set_credentials(cipher, &credentials);
    super::save(db, &row, true).await?;
    Ok(row.view(cipher))
}

/// The connector catalog: shared definitions of MCP servers to install with a few inputs.
#[utoipa::path(
    get,
    path = "/api/v1/connector-catalog",
    tag = "connectors",
    operation_id = "listConnectorCatalog",
    responses(
        (status = OK, body = Vec<CatalogEntry>),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The catalog could not be fetched"),
    )
)]
async fn list_connector_catalog(
    State(state): State<AppState>,
    _current: CurrentUser,
) -> ApiResult<Json<Vec<CatalogEntry>>> {
    let entries = state.connectors.catalog().await?;
    Ok(Json(
        entries.iter().map(|entry| entry.view.clone()).collect(),
    ))
}

/// Adds a connector to the space from a catalog entry and the inputs it asks for. An OAuth
/// connector is ready once an owner signs in. Owners only.
#[utoipa::path(
    post,
    path = "/api/v1/spaces/{space_id}/connectors/install",
    tag = "connectors",
    operation_id = "installConnector",
    params(("space_id" = String, Path)),
    request_body = InstallConnectorRequest,
    responses(
        (status = CREATED, body = Connector),
        (status = BAD_REQUEST, body = Problem, description = "Unknown entry, or inputs it does not accept"),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The id is taken"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The catalog could not be fetched"),
    )
)]
async fn install_connector(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<InstallConnectorRequest>,
) -> ApiResult<(StatusCode, Json<Connector>)> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    let entries = state.connectors.catalog().await?;
    let entry = entries
        .iter()
        .find(|entry| entry.view.id == body.catalog_id)
        .ok_or_else(|| {
            ApiError::BadRequest(
                "unknown_catalog_entry",
                "The catalog has no such connector.".into(),
            )
        })?;
    let request = from_catalog(entry, &body.inputs, body.name, body.slug)?;
    let origin = (entry.view.id.clone(), i64::from(entry.view.version));
    let connector = insert(&state.db, &state.cipher, space_id, request, Some(origin)).await?;
    Ok((StatusCode::CREATED, Json(connector)))
}

/// The connector `entry` makes with `inputs`; `name` and `slug` default to the entry's.
pub(super) fn from_catalog(
    entry: &super::catalog::Entry,
    inputs: &serde_json::Map<String, Value>,
    name: Option<String>,
    slug: Option<String>,
) -> ApiResult<CreateConnectorRequest> {
    let rendered = entry.render(inputs)?;
    Ok(CreateConnectorRequest {
        name: name.unwrap_or_else(|| entry.view.name.clone()),
        slug: Some(slug.unwrap_or_else(|| entry.view.id.clone())),
        url: rendered.url,
        description: Some(entry.view.description.clone()),
        exposure: Some(rendered.exposure),
        auth_kind: rendered.auth_kind,
        headers: rendered.headers,
        oauth_client_id: rendered.oauth_client_id,
        oauth_client_secret: None,
        oauth_scope: rendered.oauth_scope,
    })
}

/// Changes a connector. Running agents that use it reconnect once their current work settles.
#[utoipa::path(
    patch,
    path = "/api/v1/connectors/{id}",
    tag = "connectors",
    operation_id = "updateConnector",
    params(("id" = String, Path, description = "Connector id")),
    request_body = UpdateConnectorRequest,
    responses(
        (status = OK, body = Connector),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem), (status = NOT_FOUND, body = Problem),
    )
)]
async fn update_connector(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<UpdateConnectorRequest>,
) -> ApiResult<Json<Connector>> {
    let mut row = super::get_for(&state.db, &current, &id, true).await?;
    let mut credentials = row.credentials(&state.cipher);
    if let Some(name) = body.name {
        row.name = super::validate_name(&name)?;
    }
    if let Some(description) = body.description {
        row.description = super::validate_description(&description)?;
    }
    if let Some(exposure) = body.exposure {
        exposure.as_str().clone_into(&mut row.exposure);
    }
    if let Some(url) = body.url {
        let url = super::validate_url(&url)?;
        if url != row.url {
            // Tokens and registered clients are for the old server.
            credentials.tokens = None;
            credentials.registration = None;
            row.oauth_authorized_at = None;
            row.auth_error = None;
            row.url = url;
        }
    }
    apply_auth(
        &mut row,
        &mut credentials,
        AuthChanges {
            kind: body.auth_kind,
            headers: body.headers,
            client_id: body.oauth_client_id,
            client_secret: body.oauth_client_secret,
            scope: body.oauth_scope,
        },
    )?;
    row.set_credentials(&state.cipher, &credentials);
    row.updated_at = now_millis();
    super::save(&state.db, &row, false).await?;
    refresh_agents_using(&state, &row.id).await?;
    Ok(Json(row.view(&state.cipher)))
}

/// Deletes a connector. Running agents that used it drop it once their current work settles.
#[utoipa::path(
    delete,
    path = "/api/v1/connectors/{id}",
    tag = "connectors",
    operation_id = "deleteConnector",
    params(("id" = String, Path, description = "Connector id")),
    responses((status = NO_CONTENT), (status = FORBIDDEN, body = Problem), (status = NOT_FOUND, body = Problem))
)]
async fn delete_connector(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let row = super::get_for(&state.db, &current, &id, true).await?;
    let users = super::agents_using(&state.db, &row.id).await?;
    super::delete(&state.db, &row.id).await?;
    state.agents.refresh_connectors(&users).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Connects to the server as an agent would and lists its tools.
#[utoipa::path(
    post,
    path = "/api/v1/connectors/{id}/check",
    tag = "connectors",
    operation_id = "checkConnector",
    params(("id" = String, Path, description = "Connector id")),
    responses(
        (status = OK, body = CheckConnectorResponse),
        (status = BAD_REQUEST, body = Problem, description = "The server could not be reached, refused the credentials, or needs a sign-in"),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn check_connector(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<CheckConnectorResponse>> {
    let row = super::get_for(&state.db, &current, &id, false).await?;
    let tools = state.connectors.check(&row).await?;
    Ok(Json(CheckConnectorResponse { tools }))
}

/// Starts an OAuth sign-in. Send the browser to the returned URL; it comes back to
/// `/api/v1/connectors/oauth/callback`, then to the Connectors page.
#[utoipa::path(
    post,
    path = "/api/v1/connectors/{id}/oauth/start",
    tag = "connectors",
    operation_id = "startConnectorSignIn",
    params(("id" = String, Path, description = "Connector id")),
    responses(
        (status = OK, body = StartSignInResponse),
        (status = BAD_REQUEST, body = Problem, description = "The connector is not OAuth, or its authorization server could not be found or refused to register Tuttofare"),
        (status = FORBIDDEN, body = Problem), (status = NOT_FOUND, body = Problem),
    )
)]
async fn start_connector_sign_in(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<StartSignInResponse>> {
    let row = super::get_for(&state.db, &current, &id, true).await?;
    if row.auth_kind() != AuthKind::OAuth {
        return Err(ApiError::BadRequest(
            "not_oauth",
            "This connector does not use OAuth.".into(),
        ));
    }
    let authorization_url = oauth::start(&state.connectors, &current.user.id, &row).await?;
    Ok(Json(StartSignInResponse { authorization_url }))
}

/// Forgets the connector's OAuth tokens. Agents cannot use it until the person signs in again.
#[utoipa::path(
    post,
    path = "/api/v1/connectors/{id}/oauth/sign-out",
    tag = "connectors",
    operation_id = "signOutConnector",
    params(("id" = String, Path, description = "Connector id")),
    responses((status = OK, body = Connector), (status = FORBIDDEN, body = Problem), (status = NOT_FOUND, body = Problem))
)]
async fn sign_out_connector(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Connector>> {
    let mut row = super::get_for(&state.db, &current, &id, true).await?;
    let mut credentials = row.credentials(&state.cipher);
    credentials.tokens = None;
    row.set_credentials(&state.cipher, &credentials);
    row.oauth_authorized_at = None;
    row.auth_error = None;
    super::save_auth(&state.db, &row).await?;
    Ok(Json(row.view(&state.cipher)))
}

/// Where the authorization server sends the browser after a sign-in. Redirects to the Connectors
/// page with `connected=<id>`, or with `error=<message>` (and `connector=<id>` when known).
#[utoipa::path(
    get,
    path = "/api/v1/connectors/oauth/callback",
    tag = "connectors",
    operation_id = "connectorOAuthCallback",
    params(
        ("state" = Option<String>, Query, description = "The state Tuttofare sent"),
        ("code" = Option<String>, Query, description = "The authorization code"),
        ("iss" = Option<String>, Query, description = "The authorization server (RFC 9207)"),
        ("error" = Option<String>, Query, description = "Why the sign-in failed"),
        ("error_description" = Option<String>, Query),
    ),
    responses((status = SEE_OTHER, description = "To the Connectors page, or to sign-in"))
)]
async fn connector_oauth_callback(
    State(state): State<AppState>,
    current: Result<CurrentUser, ApiError>,
    Query(query): Query<CallbackQuery>,
) -> Redirect {
    // The cookie is `SameSite=Lax`, so it comes along on this top-level navigation. A sign-in only
    // completes for the person who started it.
    let Ok(current) = current else {
        return Redirect::to("/login");
    };
    let callback = oauth::Callback {
        state: query.state,
        code: query.code,
        iss: query.iss,
        error: query.error,
        error_description: query.error_description,
    };
    match oauth::finish(&state.connectors, &current.user.id, callback).await {
        Ok(id) => {
            if let Err(error) = refresh_agents_using(&state, &id).await {
                tracing::warn!(connector = %id, %error, "could not reconnect agents after a sign-in");
            }
            state.agents.signed_in(&id);
            let space = connector_space(&state, &id).await;
            Redirect::to(&connectors_page(space.as_deref(), &[("connected", &id)]))
        }
        Err((Some(id), message)) => {
            let space = connector_space(&state, &id).await;
            Redirect::to(&connectors_page(
                space.as_deref(),
                &[("connector", &id), ("error", &message)],
            ))
        }
        Err((None, message)) => Redirect::to(&connectors_page(None, &[("error", &message)])),
    }
}

/// The space of a connector, for sending the browser back to it.
async fn connector_space(state: &AppState, id: &str) -> Option<String> {
    super::get(&state.db, id)
        .await
        .ok()
        .flatten()
        .map(|row| row.space_id)
}

/// The web app's Connectors page of `space` (or of the space last open, when unknown) with
/// `params` in its query.
#[expect(clippy::expect_used, reason = "a literal URL, which always parses")]
fn connectors_page(space: Option<&str>, params: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://tuttofare.invalid/").expect("a valid URL");
    match space {
        Some(space) => url
            .path_segments_mut()
            .expect("an http URL has path segments")
            .clear()
            .extend(["s", space, "settings", "connectors"]),
        None => url
            .path_segments_mut()
            .expect("an http URL has path segments")
            .clear()
            .extend(["settings", "connectors"]),
    };
    url.query_pairs_mut().extend_pairs(params);
    format!("{}?{}", url.path(), url.query().unwrap_or_default())
}

/// Tuttofare's OAuth client ID metadata document. Its URL is Tuttofare's client ID at
/// authorization servers that accept such documents (Tuttofare must be on HTTPS).
#[utoipa::path(
    get,
    path = "/api/v1/connectors/oauth/client.json",
    tag = "connectors",
    operation_id = "connectorOAuthClient",
    responses((status = OK, body = Object)),
    security(())
)]
async fn connector_oauth_client(State(state): State<AppState>) -> Json<Value> {
    let connectors = &state.connectors;
    Json(json!({
        "client_id": connectors.client_metadata_url(),
        "client_name": "Tuttofare",
        "client_uri": connectors.inner.origin,
        "redirect_uris": [connectors.redirect_uri()],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    }))
}

/// The connectors an agent uses.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/connectors",
    tag = "connectors",
    operation_id = "getAgentConnectors",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = OK, body = AgentConnectors), (status = NOT_FOUND, body = Problem))
)]
async fn get_agent_connectors(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<AgentConnectors>> {
    let agent = crate::agents::get_for(&state.db, &current, &id).await?;
    Ok(Json(AgentConnectors {
        connector_ids: super::connector_ids_for_agent(&state.db, &agent.id).await?,
    }))
}

/// Chooses the connectors an agent uses. A running agent picks up the change once its current
/// work settles.
#[utoipa::path(
    put,
    path = "/api/v1/agents/{id}/connectors",
    tag = "connectors",
    operation_id = "setAgentConnectors",
    params(("id" = String, Path, description = "Agent id")),
    request_body = AgentConnectors,
    responses(
        (status = OK, body = AgentConnectors),
        (status = BAD_REQUEST, body = Problem, description = "A connector does not exist"),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn set_agent_connectors(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<AgentConnectors>,
) -> ApiResult<Json<AgentConnectors>> {
    let agent = crate::agents::get_for(&state.db, &current, &id).await?;
    let owned = super::rows(&state.db, &agent.space_id).await?;
    let mut wanted: Vec<String> = Vec::new();
    for connector_id in body.connector_ids {
        if !owned.iter().any(|row| row.id == connector_id) {
            return Err(ApiError::BadRequest(
                "unknown_connector",
                "One of those connectors does not exist.".into(),
            ));
        }
        if !wanted.contains(&connector_id) {
            wanted.push(connector_id);
        }
    }
    wanted.sort();
    let before = super::connector_ids_for_agent(&state.db, &agent.id).await?;
    if before != wanted {
        super::set_agent_connectors(&state.db, &agent.id, &wanted).await?;
        state
            .agents
            .refresh_connectors(std::slice::from_ref(&agent.id))
            .await;
    }
    Ok(Json(AgentConnectors {
        connector_ids: wanted,
    }))
}

struct AuthChanges {
    kind: Option<AuthKind>,
    headers: Option<Vec<HeaderInput>>,
    client_id: Option<String>,
    client_secret: Option<String>,
    scope: Option<String>,
}

/// Applies authentication changes to a connector and the credentials that go with it.
fn apply_auth(row: &mut Row, credentials: &mut Credentials, changes: AuthChanges) -> ApiResult<()> {
    if let Some(kind) = changes.kind
        && kind != row.auth_kind()
    {
        // Credentials of the old kind no longer apply.
        credentials.headers.clear();
        credentials.tokens = None;
        credentials.registration = None;
        credentials.client_secret = None;
        row.oauth_client_id = None;
        row.oauth_scope = None;
        row.oauth_authorized_at = None;
        row.auth_error = None;
        kind.as_str().clone_into(&mut row.auth_kind);
        if kind == AuthKind::Headers && changes.headers.as_ref().is_none_or(Vec::is_empty) {
            return Err(ApiError::BadRequest(
                "missing_headers",
                "Add at least one header, such as Authorization.".into(),
            ));
        }
    }
    match row.auth_kind() {
        AuthKind::None => {}
        AuthKind::Headers => {
            if let Some(headers) = changes.headers {
                credentials.headers = super::merge_headers(&headers, &credentials.headers)?;
                if credentials.headers.is_empty() {
                    return Err(ApiError::BadRequest(
                        "missing_headers",
                        "Add at least one header, or choose no authentication.".into(),
                    ));
                }
                row.auth_error = None;
            }
        }
        AuthKind::OAuth => {
            if let Some(client_id) = changes.client_id {
                row.oauth_client_id = super::validate_client_id(Some(&client_id))?;
            }
            if let Some(secret) = changes.client_secret {
                credentials.client_secret = (!secret.is_empty()).then_some(secret);
            }
            if row.oauth_client_id.is_none() {
                credentials.client_secret = None;
            }
            if let Some(scope) = changes.scope {
                row.oauth_scope = super::validate_scope(Some(&scope))?;
            }
        }
    }
    Ok(())
}

async fn refresh_agents_using(state: &AppState, connector_id: &str) -> ApiResult<()> {
    let users = super::agents_using(&state.db, connector_id).await?;
    state.agents.refresh_connectors(&users).await;
    Ok(())
}
