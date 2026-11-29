//! Per-space secrets, such as provider API keys, handed to that space's agents as environment
//! variables.
//!
//! A space keeps them in one place ([`Secrets`]): this server's database ([`local`]), or an
//! external secret manager such as Infisical, which is then the only source and read-only.
//!
//! Local values, and the credentials of external sources, are encrypted with XChaCha20-Poly1305
//! under a server key (`TUTTOFARE_SECRET_KEY`, or a key file created on first start). The space
//! and name are bound as associated data, so a ciphertext copied to another row does not decrypt.
//! Values are write-only through the API.

mod infisical;
pub(crate) mod local;
mod routes;
mod source;

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::Serialize;
use utoipa::ToSchema;

pub use infisical::InfisicalConfig;
pub use routes::router;
use source::External;
pub use source::{SecretSource, SecretSourceKind};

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
    /// `None` when the source does not say, as for secrets Infisical imports from elsewhere.
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
}

/// A secret of an external source that agents do not get, and why.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SkippedSecret {
    pub name: String,
    pub reason: String,
}

/// The space's secrets for agents and where they come from.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SecretList {
    pub source: SecretSourceKind,
    pub secrets: Vec<Secret>,
    /// Secrets of an external source that agents do not get, such as `PATH` or a name that is not
    /// an environment variable. Always empty for `local`.
    pub skipped: Vec<SkippedSecret>,
}

/// Why `name` cannot be a secret agents get: `(code, reason)`.
fn name_problem(name: &str) -> Option<(&'static str, String)> {
    let valid_shape = (1..=64).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if !valid_shape {
        return Some((
            "invalid_secret_name",
            "Use an environment variable name: A-Z, 0-9 and _, such as ANTHROPIC_API_KEY.".into(),
        ));
    }
    if SERVER_ONLY.contains(&name) {
        return Some((
            "managed_secret",
            format!("{name} is managed in Settings, Computers."),
        ));
    }
    if RESERVED_NAMES.contains(&name)
        || RESERVED_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
    {
        return Some((
            "reserved_secret_name",
            format!("{name} is set by the server and cannot be a secret."),
        ));
    }
    None
}

/// Checks a secret name: an upper-case environment variable that does not shadow one the server
/// sets, and is not one the server keeps for itself ([`SERVER_ONLY`]).
pub(crate) fn validate_name(name: &str) -> ApiResult<()> {
    match name_problem(name) {
        Some((code, reason)) => Err(ApiError::BadRequest(code, reason)),
        None => Ok(()),
    }
}

/// Secrets only the server uses, on the space's behalf, and never gives to agents.
///
/// A boat.dev key or sign-in would let an agent create and delete machines on the space's account.
/// They are always kept in [`local`], whatever the space's source.
pub const SERVER_ONLY: &[&str] = &[
    crate::computers::BOAT_API_KEY_SECRET,
    crate::computers::BOAT_TOKENS_SECRET,
];

/// What an external source holds, split into what agents get and what they do not.
struct Read {
    /// `(secret, value)`, by name.
    usable: Vec<(Secret, String)>,
    skipped: Vec<SkippedSecret>,
}

/// The space's secrets for agents, from wherever the space keeps them: this server's database,
/// or an external secret manager that is then the only source and read-only.
#[derive(Clone)]
pub struct Secrets {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    cipher: Cipher,
    infisical: infisical::Client,
    /// See [`Secrets::gate`].
    gates: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets").finish_non_exhaustive()
    }
}

impl Secrets {
    /// # Errors
    ///
    /// When the HTTP client for external sources cannot be built.
    pub fn new(db: Db, cipher: Cipher) -> reqwest::Result<Self> {
        Ok(Self {
            inner: Arc::new(Inner {
                db,
                cipher,
                infisical: infisical::Client::new()?,
                gates: std::sync::Mutex::default(),
            }),
        })
    }

    async fn external(&self, space_id: &str) -> ApiResult<Option<External>> {
        source::external(&self.inner.db, &self.inner.cipher, space_id).await
    }

    /// Reads an external source. `space_id` keys its cached sign-in; `None` checks new settings.
    async fn read(
        &self,
        space_id: Option<&str>,
        external: &External,
    ) -> Result<Read, infisical::Error> {
        let fetched = match external {
            External::Infisical {
                config,
                client_secret,
            } => {
                self.inner
                    .infisical
                    .fetch(space_id, config, client_secret)
                    .await?
            }
        };
        let mut read = Read {
            usable: Vec::new(),
            skipped: Vec::new(),
        };
        for secret in fetched {
            let reason = name_problem(&secret.name).map(|(_, reason)| reason);
            match (reason, secret.value) {
                (Some(reason), _) => read.skipped.push(SkippedSecret {
                    name: secret.name,
                    reason,
                }),
                (None, None) => read.skipped.push(SkippedSecret {
                    name: secret.name,
                    reason: format!(
                        "{} hides its value from this machine identity.",
                        external.kind().label()
                    ),
                }),
                (None, Some(value)) => read.usable.push((
                    Secret {
                        name: secret.name,
                        created_at: secret.created_at,
                        updated_at: secret.updated_at,
                    },
                    value,
                )),
            }
        }
        Ok(read)
    }

    /// Where the space's secrets come from. Does not decrypt the source's credential, so it
    /// answers even when that credential is unreadable.
    pub(crate) async fn source_kind(&self, space_id: &str) -> ApiResult<SecretSourceKind> {
        Ok(source::view(&self.inner.db, space_id).await?.kind)
    }

    /// Held while the space's local secrets change or its source changes, so a local write
    /// cannot slip in after connecting a source has cleared them.
    async fn gate(&self, space_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = Arc::clone(
            self.inner
                .gates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(space_id.to_owned())
                .or_default(),
        );
        gate.lock_owned().await
    }

    /// The space's secrets for agents, without values.
    ///
    /// # Errors
    ///
    /// `secret_source_unavailable` when an external source cannot be read.
    pub(crate) async fn list(&self, space_id: &str) -> ApiResult<SecretList> {
        let Some(external) = self.external(space_id).await? else {
            return Ok(SecretList {
                source: SecretSourceKind::Local,
                secrets: local::list(&self.inner.db, space_id).await?,
                skipped: Vec::new(),
            });
        };
        let read = self
            .read(Some(space_id), &external)
            .await
            .map_err(|error| error.unavailable())?;
        Ok(SecretList {
            source: external.kind(),
            secrets: read.usable.into_iter().map(|(secret, _)| secret).collect(),
            skipped: read.skipped,
        })
    }

    /// Every secret of the space as `(name, value)`, for an agent's environment, except the
    /// [`SERVER_ONLY`] ones.
    ///
    /// # Errors
    ///
    /// `secret_source_unavailable` when an external source cannot be read: an agent must not
    /// start without its secrets.
    pub(crate) async fn environment(&self, space_id: &str) -> ApiResult<Vec<(String, String)>> {
        let Some(external) = self.external(space_id).await? else {
            return local::environment(&self.inner.db, &self.inner.cipher, space_id).await;
        };
        let read = self
            .read(Some(space_id), &external)
            .await
            .map_err(|error| error.unavailable())?;
        Ok(read
            .usable
            .into_iter()
            .map(|(secret, value)| (secret.name, value))
            .collect())
    }

    /// One secret's value, as agents would get it.
    pub(crate) async fn value(&self, space_id: &str, name: &str) -> ApiResult<Option<String>> {
        if self.external(space_id).await?.is_none() {
            if SERVER_ONLY.contains(&name) {
                return Ok(None);
            }
            return local::value(&self.inner.db, &self.inner.cipher, space_id, name).await;
        }
        Ok(self
            .environment(space_id)
            .await?
            .into_iter()
            .find_map(|(found, value)| (found == name).then_some(value)))
    }

    /// Refuses changes to the secrets of a space with an external source.
    async fn require_local(&self, space_id: &str) -> ApiResult<()> {
        self.external(space_id).await?.map_or(Ok(()), |external| {
            Err(ApiError::Conflict(
                "read_only_secret_source",
                format!(
                    "This space reads its secrets from {}. Change them there.",
                    external.kind().label()
                ),
            ))
        })
    }

    /// Creates or replaces a local secret.
    ///
    /// # Errors
    ///
    /// `read_only_secret_source` when the space reads its secrets from elsewhere.
    pub(crate) async fn put(&self, space_id: &str, name: &str, value: &str) -> ApiResult<Secret> {
        let _gate = self.gate(space_id).await;
        self.require_local(space_id).await?;
        local::put(&self.inner.db, &self.inner.cipher, space_id, name, value).await
    }

    /// Deletes a local secret; `false` when there was none.
    ///
    /// # Errors
    ///
    /// `read_only_secret_source` when the space reads its secrets from elsewhere.
    pub(crate) async fn delete(&self, space_id: &str, name: &str) -> ApiResult<bool> {
        let _gate = self.gate(space_id).await;
        self.require_local(space_id).await?;
        local::delete(&self.inner.db, space_id, name).await
    }

    /// The space's source, without credentials.
    pub(crate) async fn source(&self, space_id: &str) -> ApiResult<SecretSource> {
        source::view(&self.inner.db, space_id).await
    }

    /// Makes `external` the space's only source once it answers, and deletes the space's local
    /// agent secrets. Returns how many went.
    ///
    /// # Errors
    ///
    /// `secret_source_rejected` when the source cannot be read with these settings.
    async fn connect(&self, space_id: &str, external: &External) -> ApiResult<u64> {
        self.read(None, external)
            .await
            .map_err(|error| error.rejected())?;
        let _gate = self.gate(space_id).await;
        let cleared = source::save(
            &self.inner.db,
            &self.inner.cipher,
            space_id,
            external,
            now_millis(),
        )
        .await?;
        self.inner.infisical.forget(space_id);
        Ok(cleared)
    }

    /// Goes back to local secrets, of which the space then has none. `false` when it had no
    /// external source.
    pub(crate) async fn disconnect(&self, space_id: &str) -> ApiResult<bool> {
        let _gate = self.gate(space_id).await;
        let deleted = source::delete(&self.inner.db, space_id).await?;
        self.inner.infisical.forget(space_id);
        Ok(deleted)
    }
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
