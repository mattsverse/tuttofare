use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use webauthn_rs::prelude::{
    CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
    RequestChallengeResponse, Uuid,
};
use webauthn_rs_proto::ResidentKeyRequirement;

use super::repo::{self, PasskeyInfo};
use super::{CeremonyKind, expired};
use crate::app::AppState;
use crate::auth::routes::{SessionResponse, TokenDelivery, start_session};
use crate::auth::{CurrentUser, user_by_id};
use crate::error::{ApiError, ApiResult, Problem};

pub(in crate::auth) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_passkeys))
        .routes(routes!(delete_passkey))
        .routes(routes!(start_passkey_registration))
        .routes(routes!(finish_passkey_registration))
        .routes(routes!(start_passkey_sign_in))
        .routes(routes!(finish_passkey_sign_in))
}

#[derive(Serialize, ToSchema)]
pub(super) struct PasskeyRegistrationChallenge {
    /// Send this back with the new credential.
    pub ceremony_id: String,
    /// `PublicKeyCredentialCreationOptionsJSON` under `publicKey`, for
    /// `PublicKeyCredential.parseCreationOptionsFromJSON`.
    #[schema(value_type = Object)]
    pub options: CreationChallengeResponse,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct FinishPasskeyRegistration {
    pub ceremony_id: String,
    /// What to call the passkey, such as the device it is on. Defaults to "Passkey".
    #[serde(default)]
    pub name: Option<String>,
    /// The new credential's `toJSON()`.
    #[schema(value_type = Object)]
    pub credential: RegisterPublicKeyCredential,
}

#[derive(Serialize, ToSchema)]
pub(super) struct PasskeySignInChallenge {
    /// Send this back with the assertion.
    pub ceremony_id: String,
    /// `PublicKeyCredentialRequestOptionsJSON` under `publicKey`, for
    /// `PublicKeyCredential.parseRequestOptionsFromJSON`.
    #[schema(value_type = Object)]
    pub options: RequestChallengeResponse,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct FinishPasskeySignIn {
    pub ceremony_id: String,
    /// The assertion's `toJSON()`.
    #[schema(value_type = Object)]
    pub credential: PublicKeyCredential,
    #[serde(default)]
    pub delivery: TokenDelivery,
}

/// The signed-in user's passkeys.
#[utoipa::path(
    get,
    path = "/api/v1/auth/passkeys",
    tag = "auth",
    operation_id = "listPasskeys",
    responses((status = OK, body = Vec<PasskeyInfo>))
)]
async fn list_passkeys(
    State(state): State<AppState>,
    current: CurrentUser,
) -> ApiResult<Json<Vec<PasskeyInfo>>> {
    Ok(Json(repo::list(&state.db, &current.user.id).await?))
}

/// Removes one of the signed-in user's passkeys.
#[utoipa::path(
    delete,
    path = "/api/v1/auth/passkeys/{id}",
    tag = "auth",
    operation_id = "deletePasskey",
    params(("id" = String, Path, description = "Passkey id")),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = Problem))
)]
async fn delete_passkey(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    if repo::delete(&state.db, &current.user.id, &id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// Starts adding a passkey to the signed-in user.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/registration",
    tag = "auth",
    operation_id = "startPasskeyRegistration",
    responses(
        (status = OK, body = PasskeyRegistrationChallenge),
        (status = FORBIDDEN, body = Problem, description = "Passkeys are off on this server"),
    )
)]
async fn start_passkey_registration(
    State(state): State<AppState>,
    current: CurrentUser,
) -> ApiResult<Json<PasskeyRegistrationChallenge>> {
    let webauthn = state.passkeys.require()?;
    let user = &current.user;
    let user_handle = Uuid::parse_str(&user.id).map_err(ApiError::internal)?;
    let existing = repo::passkeys_of(&state.db, &user.id)
        .await?
        .iter()
        .map(|passkey| passkey.cred_id().clone())
        .collect();
    let (mut options, registration) = webauthn
        .start_passkey_registration(user_handle, &user.email, &user.name, Some(existing))
        .map_err(ApiError::internal)?;
    // Signing in without an email needs a discoverable credential, which webauthn-rs only
    // discourages here. Finishing does not check it, so asking for one is safe.
    if let Some(selection) = &mut options.public_key.authenticator_selection {
        selection.resident_key = Some(ResidentKeyRequirement::Required);
        selection.require_resident_key = true;
    }
    let ceremony_id = state.passkeys.insert(CeremonyKind::Registration {
        user_id: user.id.clone(),
        state: registration,
    });
    Ok(Json(PasskeyRegistrationChallenge {
        ceremony_id,
        options,
    }))
}

/// Checks the new credential and adds it to the signed-in user.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/registration/finish",
    tag = "auth",
    operation_id = "finishPasskeyRegistration",
    request_body = FinishPasskeyRegistration,
    responses(
        (status = OK, body = PasskeyInfo),
        (status = BAD_REQUEST, body = Problem, description = "Expired, or the credential does not check out"),
        (status = CONFLICT, body = Problem, description = "The passkey is already added"),
    )
)]
async fn finish_passkey_registration(
    State(state): State<AppState>,
    current: CurrentUser,
    Json(body): Json<FinishPasskeyRegistration>,
) -> ApiResult<Json<PasskeyInfo>> {
    let webauthn = state.passkeys.require()?;
    let name = passkey_name(body.name.as_deref())?;
    let Some(CeremonyKind::Registration {
        user_id,
        state: registration,
    }) = state.passkeys.take(&body.ceremony_id)
    else {
        return Err(expired());
    };
    if user_id != current.user.id {
        return Err(expired());
    }
    let passkey = webauthn
        .finish_passkey_registration(&body.credential, &registration)
        .map_err(|error| {
            tracing::info!(%error, "passkey registration refused");
            ApiError::BadRequest(
                "passkey_invalid",
                "That passkey could not be verified.".into(),
            )
        })?;
    Ok(Json(
        repo::create(&state.db, &current.user.id, &name, &passkey).await?,
    ))
}

/// Starts signing in with a passkey. The browser offers the passkeys it has for this site.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/sign-in",
    tag = "auth",
    operation_id = "startPasskeySignIn",
    responses(
        (status = OK, body = PasskeySignInChallenge),
        (status = FORBIDDEN, body = Problem, description = "Passkeys are off on this server"),
    )
)]
async fn start_passkey_sign_in(
    State(state): State<AppState>,
) -> ApiResult<Json<PasskeySignInChallenge>> {
    let webauthn = state.passkeys.require()?;
    let (options, authentication) = webauthn
        .start_discoverable_authentication()
        .map_err(ApiError::internal)?;
    let ceremony_id = state.passkeys.insert(CeremonyKind::SignIn(authentication));
    Ok(Json(PasskeySignInChallenge {
        ceremony_id,
        options,
    }))
}

/// Signs in with the passkey the browser chose.
#[utoipa::path(
    post,
    path = "/api/v1/auth/passkeys/sign-in/finish",
    tag = "auth",
    operation_id = "finishPasskeySignIn",
    request_body = FinishPasskeySignIn,
    responses(
        (status = OK, body = SessionResponse),
        (status = BAD_REQUEST, body = Problem, description = "The request expired"),
        (status = UNAUTHORIZED, body = Problem, description = "Unknown or invalid passkey"),
    )
)]
async fn finish_passkey_sign_in(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<FinishPasskeySignIn>,
) -> ApiResult<Response> {
    let webauthn = state.passkeys.require()?;
    let Some(CeremonyKind::SignIn(authentication)) = state.passkeys.take(&body.ceremony_id) else {
        return Err(expired());
    };
    let (user_handle, credential_id) = webauthn
        .identify_discoverable_authentication(&body.credential)
        .map_err(|error| {
            tracing::info!(%error, "passkey sign-in without a user handle");
            ApiError::Unauthenticated
        })?;
    // The passkey must exist and belong to the user its handle names.
    let Some(mut stored) = repo::by_credential_id(&state.db, credential_id).await? else {
        return Err(ApiError::Unauthenticated);
    };
    if stored.user_id != user_handle.to_string() {
        return Err(ApiError::Unauthenticated);
    }
    let result = webauthn
        .finish_discoverable_authentication_v2(&body.credential, authentication, &stored.passkey)
        .map_err(|error| {
            tracing::info!(%error, passkey = stored.id, "passkey sign-in refused");
            ApiError::Unauthenticated
        })?;
    let changed = stored.passkey.update_credential(&result) == Some(true);
    if !repo::record_use(&state.db, &stored, changed).await? {
        return Err(ApiError::Unauthenticated);
    }
    let user = user_by_id(&state.db, &stored.user_id).await?;
    start_session(&state, &headers, user, body.delivery).await
}

fn passkey_name(name: Option<&str>) -> ApiResult<String> {
    let name = name.map(str::trim).filter(|name| !name.is_empty());
    match name {
        None => Ok("Passkey".to_owned()),
        Some(name) if name.chars().count() <= 100 => Ok(name.to_owned()),
        Some(_) => Err(ApiError::BadRequest(
            "invalid_name",
            "Enter a name of up to 100 characters.".into(),
        )),
    }
}
