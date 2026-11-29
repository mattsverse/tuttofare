use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{CustomProvider, Row};
use crate::agents::DesiredState;
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};
use crate::runtime::{BUILTIN_PROVIDERS, builtin_for};
use crate::secrets::SecretSourceKind;
use crate::time::now_millis;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_providers))
        .routes(routes!(update_builtin_provider))
        .routes(routes!(list_custom_providers, create_custom_provider))
        .routes(routes!(update_custom_provider, delete_custom_provider))
        .routes(routes!(probe_models))
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum ProviderKind {
    Builtin,
    Custom,
}

#[derive(Serialize, ToSchema)]
pub(super) struct ModelOption {
    pub id: String,
    pub name: String,
    pub context_window: Option<u64>,
    pub reasoning: bool,
    pub images: bool,
}

/// One choice for an agent's provider.
#[derive(Serialize, ToSchema)]
pub(super) struct ProviderOption {
    /// The provider part of `provider/model`.
    pub id: String,
    pub name: String,
    /// The account this belongs to: one key can serve several pi providers (OpenCode Zen and Go).
    pub group: String,
    pub kind: ProviderKind,
    /// Built-in: the secret that holds its key.
    pub env_var: Option<String>,
    /// Custom: the endpoint's id, for editing it.
    pub custom_provider_id: Option<String>,
    /// Whether agents can use it now: a built-in has its key, a custom one always.
    pub connected: bool,
    /// Where agents send its requests. Built-in: the space's override, `None` for pi's own API.
    /// Custom: the endpoint's URL.
    pub base_url: Option<String>,
    pub models: Vec<ModelOption>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct ProvidersResponse {
    pub providers: Vec<ProviderOption>,
    /// Set when pi's model catalog could not be loaded; built-in providers then list no models.
    pub catalog_error: Option<String>,
    /// Where the space keeps the secrets built-in providers' keys are read from. Keys of an
    /// external source are added there, not in Tuttofare.
    pub secret_source: SecretSourceKind,
    /// Set when the space's secret manager could not be read; built-in providers then show as not
    /// connected.
    pub secret_source_error: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct CreateCustomProviderRequest {
    pub name: String,
    /// The provider part of `provider/model`, such as `ollama`. Cannot change later.
    pub slug: String,
    pub base_url: String,
    /// The space's secret that holds the key, such as `OLLAMA_API_KEY`. Omit it, or leave it
    /// empty, for servers without keys.
    pub api_key_secret: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
}

/// Changes to an endpoint. Omitted fields keep their value; an empty `api_key_secret` removes the
/// key.
#[derive(Deserialize, ToSchema)]
pub(super) struct UpdateCustomProviderRequest {
    pub name: Option<String>,
    pub base_url: Option<String>,
    pub api_key_secret: Option<String>,
    pub models: Option<Vec<String>>,
}

/// Where to look for models: a URL and a key, or a saved endpoint's. The key is `api_key` when
/// given, else the value of the space's secret `api_key_secret`, else the saved endpoint's.
#[derive(Deserialize, ToSchema)]
pub(super) struct ProbeModelsRequest {
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub api_key_secret: Option<String>,
    pub custom_provider_id: Option<String>,
}

/// A built-in provider's settings in the space.
#[derive(Deserialize, ToSchema)]
pub(super) struct UpdateBuiltinProviderRequest {
    /// Where to send the provider's requests instead of its own API, such as a proxy or gateway
    /// that speaks the same API (`https://gateway.example.com`). `null` or empty uses pi's own.
    pub base_url: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct BuiltinProviderSettings {
    /// The pi provider id, such as `anthropic`.
    pub provider: String,
    pub base_url: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct ProbeModelsResponse {
    pub models: Vec<String>,
}

/// Every provider an agent of the space can use, with its models and whether it is connected.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/providers",
    tag = "providers",
    operation_id = "listProviders",
    params(("space_id" = String, Path)),
    responses((status = OK, body = ProvidersResponse), (status = NOT_FOUND, body = Problem))
)]
async fn list_providers(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<ProvidersResponse>> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    let secret_source = state.secrets.source_kind(&space_id).await?;
    let (secrets, secret_source_error) = match state.secrets.list(&space_id).await {
        Ok(list) => (list.secrets, None),
        Err(ApiError::Unavailable(_, detail)) => (Vec::new(), Some(detail)),
        Err(error) => return Err(error),
    };
    let (catalog, catalog_error) = match state.agents.runtime().catalog().await {
        Ok(catalog) => (catalog, None),
        Err(error) => {
            tracing::warn!(%error, "could not load pi's model catalog");
            (Arc::default(), Some(error.to_string()))
        }
    };
    let base_urls = super::builtin_base_urls(&state.db, &space_id).await?;
    let mut providers = Vec::new();
    for builtin in BUILTIN_PROVIDERS {
        let connected = secrets.iter().any(|secret| secret.name == builtin.env_var);
        for pi_id in builtin.pi_ids {
            providers.push(ProviderOption {
                id: (*pi_id).to_owned(),
                name: if builtin.pi_ids.len() > 1 {
                    format!("{} ({pi_id})", builtin.name)
                } else {
                    builtin.name.to_owned()
                },
                group: builtin.name.to_owned(),
                kind: ProviderKind::Builtin,
                env_var: Some(builtin.env_var.to_owned()),
                custom_provider_id: None,
                connected,
                base_url: base_urls
                    .iter()
                    .find_map(|(id, url)| (id == pi_id).then(|| url.clone())),
                models: catalog
                    .iter()
                    .filter(|model| model.provider == *pi_id)
                    .map(|model| ModelOption {
                        id: model.id.clone(),
                        name: model.name.clone(),
                        context_window: model.context_window,
                        reasoning: model.reasoning,
                        images: model.images,
                    })
                    .collect(),
            });
        }
    }
    for row in super::rows(&state.db, &space_id).await? {
        let custom = row.view();
        providers.push(ProviderOption {
            id: custom.slug,
            group: custom.name.clone(),
            name: custom.name,
            kind: ProviderKind::Custom,
            env_var: None,
            custom_provider_id: Some(custom.id),
            connected: true,
            base_url: Some(custom.base_url),
            models: custom
                .models
                .into_iter()
                .map(|id| ModelOption {
                    name: id.clone(),
                    id,
                    context_window: None,
                    reasoning: false,
                    images: false,
                })
                .collect(),
        });
    }
    Ok(Json(ProvidersResponse {
        providers,
        catalog_error,
        secret_source,
        secret_source_error,
    }))
}

/// Changes how the space reaches a built-in provider: its base URL. Running agents that use it
/// restart to pick up the change. Owners only.
#[utoipa::path(
    put,
    path = "/api/v1/spaces/{space_id}/providers/{provider}",
    tag = "providers",
    operation_id = "updateBuiltinProvider",
    params(
        ("space_id" = String, Path),
        ("provider" = String, Path, description = "pi provider id, such as `anthropic`"),
    ),
    request_body = UpdateBuiltinProviderRequest,
    responses(
        (status = OK, body = BuiltinProviderSettings),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem, description = "No such space, or not a built-in provider"),
    )
)]
async fn update_builtin_provider(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, provider)): Path<(String, String)>,
    Json(body): Json<UpdateBuiltinProviderRequest>,
) -> ApiResult<Json<BuiltinProviderSettings>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    if builtin_for(&provider).is_none() {
        return Err(ApiError::NotFound);
    }
    let base_url = super::validate_builtin_base_url(body.base_url.as_deref().unwrap_or(""))?;
    if super::set_builtin_base_url(&state.db, &space_id, &provider, base_url.as_deref()).await? {
        restart_users(&state, &space_id, &provider).await?;
    }
    Ok(Json(BuiltinProviderSettings { provider, base_url }))
}

/// Restarts the space's running agents whose model is on `provider`.
async fn restart_users(state: &AppState, space_id: &str, provider: &str) -> ApiResult<()> {
    for agent_id in super::agents_using(&state.db, space_id, provider).await? {
        let running = crate::agents::get(&state.db, &agent_id)
            .await?
            .is_some_and(|agent| agent.desired_state == DesiredState::Running);
        if running {
            state.agents.restart(&agent_id).await;
        }
    }
    Ok(())
}

/// The space's OpenAI-compatible endpoints.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/custom-providers",
    tag = "providers",
    operation_id = "listCustomProviders",
    params(("space_id" = String, Path)),
    responses((status = OK, body = Vec<CustomProvider>), (status = NOT_FOUND, body = Problem))
)]
async fn list_custom_providers(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Vec<CustomProvider>>> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    let rows = super::rows(&state.db, &space_id).await?;
    Ok(Json(rows.iter().map(Row::view).collect()))
}

/// Adds an OpenAI-compatible endpoint to the space. Owners only.
#[utoipa::path(
    post,
    path = "/api/v1/spaces/{space_id}/custom-providers",
    tag = "providers",
    operation_id = "createCustomProvider",
    params(("space_id" = String, Path)),
    request_body = CreateCustomProviderRequest,
    responses(
        (status = CREATED, body = CustomProvider),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The id is taken"),
    )
)]
async fn create_custom_provider(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<CreateCustomProviderRequest>,
) -> ApiResult<(StatusCode, Json<CustomProvider>)> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    let id = uuid::Uuid::now_v7().to_string();
    let now = now_millis();
    let api_key_secret = super::validate_key_secret(body.api_key_secret.as_deref().unwrap_or(""))?;
    let row = Row {
        slug: super::validate_slug(&body.slug)?,
        name: super::validate_name(&body.name)?,
        base_url: super::validate_base_url(&body.base_url)?,
        models: serde_json::Value::from(super::validate_models(&body.models)?).to_string(),
        api_key_secret,
        id,
        space_id,
        created_at: now,
        updated_at: now,
    };
    super::save(&state.db, &row, true).await?;
    Ok((StatusCode::CREATED, Json(row.view())))
}

/// Changes an endpoint. Running agents that use it restart to pick up the change. Owners only.
#[utoipa::path(
    patch,
    path = "/api/v1/custom-providers/{id}",
    tag = "providers",
    operation_id = "updateCustomProvider",
    params(("id" = String, Path, description = "Custom provider id")),
    request_body = UpdateCustomProviderRequest,
    responses(
        (status = OK, body = CustomProvider),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn update_custom_provider(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<UpdateCustomProviderRequest>,
) -> ApiResult<Json<CustomProvider>> {
    let mut row = super::get_managed(&state.db, &current, &id).await?;
    if let Some(name) = body.name {
        row.name = super::validate_name(&name)?;
    }
    if let Some(base_url) = body.base_url {
        row.base_url = super::validate_base_url(&base_url)?;
    }
    if let Some(models) = body.models {
        row.models = serde_json::Value::from(super::validate_models(&models)?).to_string();
    }
    if let Some(name) = body.api_key_secret {
        row.api_key_secret = super::validate_key_secret(&name)?;
    }
    row.updated_at = now_millis();
    super::save(&state.db, &row, false).await?;
    restart_users(&state, &row.space_id, &row.slug).await?;
    Ok(Json(row.view()))
}

/// Deletes an endpoint that no agent uses. Owners only.
#[utoipa::path(
    delete,
    path = "/api/v1/custom-providers/{id}",
    tag = "providers",
    operation_id = "deleteCustomProvider",
    params(("id" = String, Path, description = "Custom provider id")),
    responses(
        (status = NO_CONTENT),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "Agents still use it"),
    )
)]
async fn delete_custom_provider(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let row = super::get_managed(&state.db, &current, &id).await?;
    let users = super::agents_using(&state.db, &row.space_id, &row.slug).await?;
    if !users.is_empty() {
        return Err(ApiError::Conflict(
            "provider_in_use",
            format!(
                "{} agent(s) use {}. Switch them to another model first.",
                users.len(),
                row.name
            ),
        ));
    }
    super::delete(&state.db, &row.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Asks an OpenAI-compatible endpoint which models it serves (`GET {base_url}/models`). Owners
/// of the space only.
#[utoipa::path(
    post,
    path = "/api/v1/spaces/{space_id}/custom-providers/probe",
    tag = "providers",
    operation_id = "probeModels",
    params(("space_id" = String, Path)),
    request_body = ProbeModelsRequest,
    responses(
        (status = OK, body = ProbeModelsResponse),
        (status = BAD_REQUEST, body = Problem, description = "The endpoint could not be reached or did not list models"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The space's secret manager cannot be read"),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn probe_models(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<ProbeModelsRequest>,
) -> ApiResult<Json<ProbeModelsResponse>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    let saved = match &body.custom_provider_id {
        Some(id) => Some(super::get_in_space(&state.db, &space_id, id).await?),
        None => None,
    };
    let base_url = match (&body.base_url, &saved) {
        (Some(url), _) => super::validate_base_url(url)?,
        (None, Some(row)) => row.base_url.clone(),
        // An empty URL is invalid: this returns its error.
        (None, None) => super::validate_base_url("")?,
    };
    let secret = match body.api_key_secret.as_deref() {
        Some(name) => super::validate_key_secret(name)?,
        None => saved.as_ref().and_then(|row| row.api_key_secret.clone()),
    };
    let api_key = match (body.api_key.clone().filter(|key| !key.is_empty()), secret) {
        (Some(key), _) => Some(key),
        (None, Some(name)) => Some(state.secrets.value(&space_id, &name).await?.ok_or_else(
            || {
                ApiError::BadRequest(
                    "missing_key_secret",
                    format!("The space has no secret {name}. Add it first."),
                )
            },
        )?),
        (None, None) => None,
    };
    super::probe(&base_url, api_key.as_deref())
        .await
        .map(|models| Json(ProbeModelsResponse { models }))
        .map_err(|message| ApiError::BadRequest("probe_failed", message))
}
