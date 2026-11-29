use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::infisical::InfisicalConfig;
use super::source::External;
use super::{Secret, SecretList, SecretSource};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_secrets))
        .routes(routes!(put_secret, delete_secret))
        .routes(routes!(
            get_secret_source,
            put_secret_source,
            delete_secret_source
        ))
}

#[derive(Deserialize, ToSchema)]
pub(super) struct PutSecretRequest {
    pub value: String,
}

/// An external secret manager to read the space's secrets from.
#[derive(Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum PutSecretSourceRequest {
    /// An Infisical project, read as a machine identity with Universal Auth.
    Infisical {
        /// Defaults to `https://app.infisical.com`.
        #[serde(default)]
        site_url: String,
        project_id: String,
        environment: String,
        /// Defaults to `/`.
        #[serde(default)]
        secret_path: String,
        client_id: String,
        /// The identity's client secret. Omit it to keep the one already stored.
        client_secret: Option<String>,
    },
}

#[derive(Serialize, ToSchema)]
pub(super) struct PutSecretSourceResponse {
    pub source: SecretSource,
    /// How many of the space's local secrets were deleted, now that the source holds them.
    pub deleted_local_secrets: u64,
}

/// The space's secrets and where they come from. Values are never returned. Owners only.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/secrets",
    tag = "secrets",
    operation_id = "listSecrets",
    params(("space_id" = String, Path)),
    responses(
        (status = OK, body = SecretList),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The space's secret manager cannot be read"),
    )
)]
async fn list_secrets(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<SecretList>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    Ok(Json(state.secrets.list(&space_id).await?))
}

/// Creates or replaces a secret of the space. Running agents see the new value after a restart.
/// Owners only, and only for spaces that keep their secrets on this server.
#[utoipa::path(
    put,
    path = "/api/v1/spaces/{space_id}/secrets/{name}",
    tag = "secrets",
    operation_id = "putSecret",
    params(
        ("space_id" = String, Path),
        ("name" = String, Path, description = "Environment variable name, such as ANTHROPIC_API_KEY"),
    ),
    request_body = PutSecretRequest,
    responses(
        (status = OK, body = Secret),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The space reads its secrets from a secret manager"),
    )
)]
async fn put_secret(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, name)): Path<(String, String)>,
    Json(body): Json<PutSecretRequest>,
) -> ApiResult<Json<Secret>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    super::validate_name(&name)?;
    if body.value.is_empty() || body.value.len() > 16 * 1024 {
        return Err(ApiError::BadRequest(
            "invalid_secret_value",
            "Enter a value of 1 byte to 16 KiB.".into(),
        ));
    }
    Ok(Json(
        state.secrets.put(&space_id, &name, &body.value).await?,
    ))
}

/// Deletes a secret of the space. Deleting a built-in provider's key disconnects it and clears
/// its base URL. Owners only, and only for spaces that keep their secrets on this server.
#[utoipa::path(
    delete,
    path = "/api/v1/spaces/{space_id}/secrets/{name}",
    tag = "secrets",
    operation_id = "deleteSecret",
    params(
        ("space_id" = String, Path),
        ("name" = String, Path, description = "Environment variable name"),
    ),
    responses(
        (status = NO_CONTENT),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The space reads its secrets from a secret manager"),
    )
)]
async fn delete_secret(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    super::validate_name(&name)?;
    if state.secrets.delete(&space_id, &name).await? {
        // Disconnecting a built-in provider also drops its base URL.
        crate::providers::forget_builtin(&state.db, &space_id, &name).await?;
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// Where the space's agents get their secrets. Owners only.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/secret-source",
    tag = "secrets",
    operation_id = "getSecretSource",
    params(("space_id" = String, Path)),
    responses(
        (status = OK, body = SecretSource),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn get_secret_source(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<SecretSource>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    Ok(Json(state.secrets.source(&space_id).await?))
}

/// Reads the space's secrets from a secret manager from now on, read-only, once it answers with
/// these settings. The manager becomes the only source: the space's local secrets are deleted,
/// and running agents restart with the manager's. Owners only.
#[utoipa::path(
    put,
    path = "/api/v1/spaces/{space_id}/secret-source",
    tag = "secrets",
    operation_id = "putSecretSource",
    params(("space_id" = String, Path)),
    request_body = PutSecretSourceRequest,
    responses(
        (status = OK, body = PutSecretSourceResponse),
        (status = BAD_REQUEST, body = Problem, description = "Invalid settings, or the manager refused them"),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn put_secret_source(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<PutSecretSourceRequest>,
) -> ApiResult<Json<PutSecretSourceResponse>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    let PutSecretSourceRequest::Infisical {
        site_url,
        project_id,
        environment,
        secret_path,
        client_id,
        client_secret,
    } = body;
    let config = InfisicalConfig {
        site_url,
        project_id,
        environment,
        secret_path,
        client_id,
    }
    .validated()?;
    let client_secret = match client_secret.map(|secret| secret.trim().to_owned()) {
        Some(secret) if !secret.is_empty() && secret.len() <= 1024 => secret,
        Some(_) => {
            return Err(ApiError::BadRequest(
                "invalid_secret_source",
                "Enter the machine identity's client secret.".into(),
            ));
        }
        // The stored secret is only kept for the same address and identity: sent anywhere else,
        // it would reach a server the owner who entered it never chose.
        None => match state.secrets.external(&space_id).await.ok().flatten() {
            Some(External::Infisical {
                config: stored,
                client_secret,
            }) if stored.site_url == config.site_url && stored.client_id == config.client_id => {
                client_secret
            }
            _ => {
                return Err(ApiError::BadRequest(
                    "invalid_secret_source",
                    "Enter the machine identity's client secret.".into(),
                ));
            }
        },
    };
    let deleted_local_secrets = state
        .secrets
        .connect(
            &space_id,
            &External::Infisical {
                config,
                client_secret,
            },
        )
        .await?;
    restart_running(&state, &space_id).await?;
    Ok(Json(PutSecretSourceResponse {
        source: state.secrets.source(&space_id).await?,
        deleted_local_secrets,
    }))
}

/// Stops reading the space's secrets from a secret manager. The space then keeps its secrets on
/// this server and has none until owners add them; running agents restart without the manager's.
/// Owners only.
#[utoipa::path(
    delete,
    path = "/api/v1/spaces/{space_id}/secret-source",
    tag = "secrets",
    operation_id = "deleteSecretSource",
    params(("space_id" = String, Path)),
    responses(
        (status = NO_CONTENT),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem, description = "No secret manager is connected"),
    )
)]
async fn delete_secret_source(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<StatusCode> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    if !state.secrets.disconnect(&space_id).await? {
        return Err(ApiError::NotFound);
    }
    restart_running(&state, &space_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Restarts the space's running agents, sub-agents included, so they start with secrets from the
/// new source.
async fn restart_running(state: &AppState, space_id: &str) -> ApiResult<()> {
    for id in crate::agents::running_ids_in_space(&state.db, space_id).await? {
        // Restarts take a while each: skip an agent someone stopped meanwhile.
        let still_running = crate::agents::get(&state.db, &id)
            .await?
            .is_some_and(|agent| agent.desired_state == crate::agents::DesiredState::Running);
        if still_running {
            state.agents.restart(&id).await;
        }
    }
    Ok(())
}
