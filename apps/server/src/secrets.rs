//! Per-space secrets, such as provider API keys, handed to that space's agents as environment
//! variables.
//!
//! Values are encrypted with XChaCha20-Poly1305 under a server key (`TUTTOFARE_SECRET_KEY`, or a
//! key file created on first start). The space and name are bound as associated data, so a
//! ciphertext copied to another row does not decrypt. Values are write-only through the API.

mod routes;

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::Serialize;
use utoipa::ToSchema;

pub use routes::router;

use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;

/// Names the server sets itself or that change how programs load code. An agent's own secrets
/// may not override them.
const RESERVED_NAMES: &[&str] = &["HOME", "PATH", "LANG", "LC_ALL", "TZ", "TMPDIR", "SHELL"];
const RESERVED_PREFIXES: &[&str] = &["PI_", "TUTTOFARE_", "LD_", "DYLD_", "NODE_", "BUN_"];

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("TUTTOFARE_SECRET_KEY must be {KEY_LEN} bytes, base64-encoded")]
    InvalidKey,
    #[error("could not read or create the secret key file {path}: {source}")]
    File {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// Encrypts and decrypts secret values.
#[derive(Clone)]
pub struct Cipher(Arc<XChaCha20Poly1305>);

impl std::fmt::Debug for Cipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the key.
        f.debug_tuple("Cipher").finish_non_exhaustive()
    }
}

impl Cipher {
    #[must_use]
    pub fn from_key(key: &[u8; KEY_LEN]) -> Self {
        Self(Arc::new(XChaCha20Poly1305::new(&(*key).into())))
    }

    /// A key that only lives in memory, for tests.
    #[must_use]
    pub fn random() -> Self {
        Self::from_key(&random_bytes())
    }

    /// Uses `explicit` (base64) when given, otherwise reads `key_file`, creating it with a new
    /// random key (mode 0600) on first start.
    ///
    /// # Errors
    ///
    /// When the key is not 32 bytes of base64, or the key file cannot be read or created.
    pub fn load(explicit: Option<&str>, key_file: &Path) -> Result<Self, KeyError> {
        if let Some(encoded) = explicit {
            return decode_key(encoded.trim()).map(|key| Self::from_key(&key));
        }
        let file_error = |source| KeyError::File {
            path: key_file.display().to_string(),
            source,
        };
        match std::fs::read_to_string(key_file) {
            Ok(encoded) => decode_key(encoded.trim()).map(|key| Self::from_key(&key)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let key = random_bytes::<KEY_LEN>();
                if let Some(parent) = key_file.parent() {
                    std::fs::create_dir_all(parent).map_err(file_error)?;
                }
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
                let mut file = options.open(key_file).map_err(file_error)?;
                writeln!(file, "{}", STANDARD.encode(key)).map_err(file_error)?;
                tracing::warn!(
                    path = %key_file.display(),
                    "created a new secret key; back it up, secrets cannot be read without it"
                );
                Ok(Self::from_key(&key))
            }
            Err(error) => Err(file_error(error)),
        }
    }

    /// `base64(nonce || ciphertext)`.
    #[must_use]
    #[expect(
        clippy::expect_used,
        clippy::missing_panics_doc,
        reason = "XChaCha20-Poly1305 only fails on inputs over 256 GiB"
    )]
    pub fn encrypt(&self, aad: &str, plaintext: &str) -> String {
        let nonce: [u8; NONCE_LEN] = random_bytes();
        let ciphertext = self
            .0
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .expect("encryption into a Vec does not fail");
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ciphertext);
        STANDARD.encode(out)
    }

    #[must_use]
    pub fn decrypt(&self, aad: &str, stored: &str) -> Option<String> {
        let bytes = STANDARD.decode(stored).ok()?;
        if bytes.len() < NONCE_LEN {
            return None;
        }
        let (nonce, ciphertext) = bytes.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce.try_into().ok()?;
        let plaintext = self
            .0
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .ok()?;
        String::from_utf8(plaintext).ok()
    }
}

fn decode_key(encoded: &str) -> Result<[u8; KEY_LEN], KeyError> {
    STANDARD
        .decode(encoded)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(KeyError::InvalidKey)
}

#[expect(
    clippy::expect_used,
    reason = "without an OS random source the server cannot run safely"
)]
fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    bytes
}

fn associated_data(space_id: &str, name: &str) -> String {
    format!("secret:{space_id}:{name}")
}

/// A secret's metadata. The value is never returned.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Secret {
    /// The environment variable agents see, such as `ANTHROPIC_API_KEY`.
    pub name: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Checks a secret name: an upper-case environment variable that does not shadow one the server
/// sets, and is not one the server keeps for itself ([`SERVER_ONLY`]).
pub(crate) fn validate_name(name: &str) -> ApiResult<()> {
    let valid_shape = (1..=64).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if !valid_shape {
        return Err(ApiError::BadRequest(
            "invalid_secret_name",
            "Use an environment variable name: A-Z, 0-9 and _, such as ANTHROPIC_API_KEY.".into(),
        ));
    }
    if SERVER_ONLY.contains(&name) {
        return Err(ApiError::BadRequest(
            "managed_secret",
            format!("{name} is managed in Settings, Computers."),
        ));
    }
    if RESERVED_NAMES.contains(&name)
        || RESERVED_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
    {
        return Err(ApiError::BadRequest(
            "reserved_secret_name",
            format!("{name} is set by the server and cannot be a secret."),
        ));
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct SecretRow {
    name: String,
    created_at: i64,
    updated_at: i64,
}

/// The person's secrets for agents: every one except the [`SERVER_ONLY`] ones, which are managed
/// where they are used.
pub(crate) async fn list(db: &Db, space_id: &str) -> ApiResult<Vec<Secret>> {
    let rows: Vec<SecretRow> = sqlx::query_as(
        "SELECT name, created_at, updated_at FROM secrets WHERE space_id = $1 ORDER BY name",
    )
    .bind(space_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows
        .into_iter()
        .filter(|row| !SERVER_ONLY.contains(&row.name.as_str()))
        .map(|row| Secret {
            name: row.name,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
        .collect())
}

/// Creates or replaces a secret.
pub(crate) async fn put(
    db: &Db,
    cipher: &Cipher,
    space_id: &str,
    name: &str,
    value: &str,
) -> ApiResult<Secret> {
    let ciphertext = cipher.encrypt(&associated_data(space_id, name), value);
    let now = now_millis();
    sqlx::query(
        "INSERT INTO secrets (id, space_id, name, ciphertext, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5) \
         ON CONFLICT (space_id, name) DO UPDATE SET ciphertext = $4, updated_at = $5",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(space_id)
    .bind(name)
    .bind(&ciphertext)
    .bind(now)
    .execute(db.pool())
    .await?;
    let created_at: i64 =
        sqlx::query_scalar("SELECT created_at FROM secrets WHERE space_id = $1 AND name = $2")
            .bind(space_id)
            .bind(name)
            .fetch_one(db.pool())
            .await?;
    Ok(Secret {
        name: name.to_owned(),
        created_at,
        updated_at: now,
    })
}

pub(crate) async fn delete(db: &Db, space_id: &str, name: &str) -> ApiResult<bool> {
    let result = sqlx::query("DELETE FROM secrets WHERE space_id = $1 AND name = $2")
        .bind(space_id)
        .bind(name)
        .execute(db.pool())
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Secrets only the server uses, on the space's behalf, and never gives to agents: a boat.dev key
/// or sign-in would let an agent create and delete machines on the space's account.
pub const SERVER_ONLY: &[&str] = &[
    crate::computers::BOAT_API_KEY_SECRET,
    crate::computers::BOAT_TOKENS_SECRET,
];

/// One secret's value, or `None` when there is none or it no longer decrypts.
pub(crate) async fn value(
    db: &Db,
    cipher: &Cipher,
    space_id: &str,
    name: &str,
) -> ApiResult<Option<String>> {
    let ciphertext: Option<String> =
        sqlx::query_scalar("SELECT ciphertext FROM secrets WHERE space_id = $1 AND name = $2")
            .bind(space_id)
            .bind(name)
            .fetch_optional(db.pool())
            .await?;
    Ok(ciphertext.and_then(|ciphertext| {
        let value = cipher.decrypt(&associated_data(space_id, name), &ciphertext);
        if value.is_none() {
            tracing::warn!(%space_id, %name, "secret does not decrypt with this server key");
        }
        value
    }))
}

/// Every secret of `space_id` as `(name, value)`, for an agent's environment, except the
/// [`SERVER_ONLY`] ones. A value that no longer decrypts (the server key changed) is skipped with a
/// warning.
pub(crate) async fn environment(
    db: &Db,
    cipher: &Cipher,
    space_id: &str,
) -> ApiResult<Vec<(String, String)>> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT name, ciphertext FROM secrets WHERE space_id = $1 ORDER BY name")
            .bind(space_id)
            .fetch_all(db.pool())
            .await?;
    Ok(rows
        .into_iter()
        .filter(|(name, _)| !SERVER_ONLY.contains(&name.as_str()))
        .filter_map(|(name, ciphertext)| {
            if let Some(value) = cipher.decrypt(&associated_data(space_id, &name), &ciphertext) {
                Some((name, value))
            } else {
                tracing::warn!(%space_id, %name, "secret does not decrypt with this server key");
                None
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_binds_the_owner() {
        let cipher = Cipher::random();
        let stored = cipher.encrypt("secret:u1:KEY", "sk-123");
        assert_eq!(
            cipher.decrypt("secret:u1:KEY", &stored).as_deref(),
            Some("sk-123")
        );
        assert_eq!(cipher.decrypt("secret:u2:KEY", &stored), None);
        assert_eq!(Cipher::random().decrypt("secret:u1:KEY", &stored), None);
        // A fresh nonce every time.
        assert_ne!(stored, cipher.encrypt("secret:u1:KEY", "sk-123"));
    }

    #[test]
    fn creates_then_reuses_the_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/secret.key");
        let first = Cipher::load(None, &path).unwrap();
        let stored = first.encrypt("a", "value");
        let second = Cipher::load(None, &path).unwrap();
        assert_eq!(second.decrypt("a", &stored).as_deref(), Some("value"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn rejects_a_bad_explicit_key() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Cipher::load(Some("short"), &dir.path().join("k")),
            Err(KeyError::InvalidKey)
        ));
    }

    #[test]
    fn validates_names() {
        assert!(validate_name("ANTHROPIC_API_KEY").is_ok());
        assert!(validate_name("_X1").is_ok());
        for bad in [
            "",
            "lower",
            "1X",
            "A-B",
            "PATH",
            "PI_OFFLINE",
            "LD_PRELOAD",
            "BOAT_API_KEY",
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }
}
