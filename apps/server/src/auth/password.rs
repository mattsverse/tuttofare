use std::sync::OnceLock;

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};

use crate::error::ApiError;

pub(super) const MIN_LENGTH: usize = 10;
pub(super) const MAX_LENGTH: usize = 1024;

/// Hashes on the blocking pool: Argon2 takes tens of milliseconds of CPU.
pub(super) async fn hash(password: String) -> Result<String, ApiError> {
    tokio::task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|hash| hash.to_string())
            .map_err(ApiError::internal)
    })
    .await
    .map_err(ApiError::internal)?
}

/// Checks `password` against `stored`. With no stored hash (unknown email) it still runs one
/// verification, so the response time does not reveal whether an account exists.
pub(super) async fn verify(password: String, stored: Option<String>) -> Result<bool, ApiError> {
    static DUMMY: OnceLock<String> = OnceLock::new();
    tokio::task::spawn_blocking(move || {
        let known = stored.is_some();
        let stored = stored.unwrap_or_else(|| {
            DUMMY
                .get_or_init(|| {
                    #[expect(clippy::expect_used, reason = "hashing a constant cannot fail")]
                    let hash = Argon2::default()
                        .hash_password(b"tuttofare-timing-equalizer")
                        .expect("hashing a constant succeeds");
                    hash.to_string()
                })
                .clone()
        });
        let ok = Argon2::default()
            .verify_password(password.as_bytes(), stored.as_str())
            .is_ok();
        Ok(known && ok)
    })
    .await
    .map_err(ApiError::internal)?
}

pub(super) fn validate(password: &str) -> Result<(), ApiError> {
    let length = password.chars().count();
    if length < MIN_LENGTH {
        return Err(ApiError::BadRequest(
            "password_too_short",
            format!("Use at least {MIN_LENGTH} characters."),
        ));
    }
    if length > MAX_LENGTH {
        return Err(ApiError::BadRequest(
            "password_too_long",
            format!("Use at most {MAX_LENGTH} characters."),
        ));
    }
    Ok(())
}
