//! Password and passkey sign-in with server-side sessions.
//!
//! A session token is 32 random bytes. The database stores only its SHA-256, so a leaked database
//! cannot sign anyone in. Browsers carry the token in an `HttpOnly` cookie; other clients send
//! `Authorization: Bearer <token>`. The cookie wins when both are present.

mod passkeys;
mod password;
mod repo;
mod routes;
pub mod setup;

use axum::extract::FromRequestParts;
use axum::http::header::{AUTHORIZATION, COOKIE};
use axum::http::request::Parts;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use utoipa_axum::router::OpenApiRouter;

pub use passkeys::Passkeys;
pub(crate) use repo::user_by_id;
pub use repo::{Role, User, delete_expired_sessions};

use crate::app::AppState;
use crate::config::Config;
use crate::error::ApiError;

/// Sign-in, sessions and passkeys.
#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
    routes::router().merge(passkeys::router())
}

pub(crate) fn cookie_name(config: &Config) -> &'static str {
    // `__Host-` makes the browser refuse the cookie unless it is Secure, host-only and on `/`.
    if config.secure_cookies() {
        "__Host-tuttofare_session"
    } else {
        "tuttofare_session"
    }
}

/// A one-time first-run setup token.
#[must_use]
pub fn new_setup_token() -> String {
    new_token()
}

#[expect(
    clippy::expect_used,
    reason = "without an OS random source the server cannot issue safe tokens"
)]
pub(crate) fn new_token() -> String {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn hash_token(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

pub(crate) fn request_token<'a>(parts: &'a Parts, config: &Config) -> Option<&'a str> {
    let name = cookie_name(config);
    let from_cookie = parts
        .headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value);
    from_cookie.or_else(|| {
        parts
            .headers
            .get(AUTHORIZATION)?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")
    })
}

/// The signed-in user and their session. Add it as a handler argument to require sign-in.
#[derive(Debug, Clone)]
pub struct CurrentUser {
    pub user: User,
    pub session_id: String,
}

impl CurrentUser {
    /// # Errors
    ///
    /// [`ApiError::Forbidden`] unless the user is an admin.
    pub fn require_admin(&self) -> Result<(), ApiError> {
        if self.user.role == Role::Admin {
            Ok(())
        } else {
            Err(ApiError::Forbidden)
        }
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let token = request_token(parts, &state.config).ok_or(ApiError::Unauthenticated)?;
        repo::authenticate(&state.db, &hash_token(token))
            .await?
            .ok_or(ApiError::Unauthenticated)
    }
}
