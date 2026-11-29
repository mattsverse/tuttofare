//! Where a space's agent secrets come from (the `secret_sources` table). No row: this server's
//! database. A row: an external secret manager, read-only.

use serde::Serialize;
use utoipa::ToSchema;

use super::Cipher;
use super::infisical::InfisicalConfig;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};

/// Where the space's agents get their secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SecretSourceKind {
    /// This server's database: owners add and replace secrets in Tuttofare.
    Local,
    /// An Infisical project, read-only: secrets are changed in Infisical.
    Infisical,
}

impl SecretSourceKind {
    /// For messages.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "this server",
            Self::Infisical => "Infisical",
        }
    }
}

/// An external source's settings, and the credential that signs in to it.
#[derive(Clone)]
pub(super) enum External {
    Infisical {
        config: InfisicalConfig,
        client_secret: String,
    },
}

impl std::fmt::Debug for External {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the credential.
        match self {
            Self::Infisical { config, .. } => f
                .debug_struct("Infisical")
                .field("config", config)
                .finish_non_exhaustive(),
        }
    }
}

impl External {
    pub(super) const fn kind(&self) -> SecretSourceKind {
        match self {
            Self::Infisical { .. } => SecretSourceKind::Infisical,
        }
    }
}

/// The space's source, as owners see it. Credentials are never returned.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SecretSource {
    pub kind: SecretSourceKind,
    /// Set when `kind` is `infisical`.
    pub infisical: Option<InfisicalConfig>,
    /// When the source was connected or last changed; `None` for `local`.
    pub updated_at: Option<i64>,
}

impl SecretSource {
    pub(super) const LOCAL: Self = Self {
        kind: SecretSourceKind::Local,
        infisical: None,
        updated_at: None,
    };
}

fn credential_aad(space_id: &str) -> String {
    format!("secret-source:{space_id}")
}

#[derive(sqlx::FromRow)]
struct Row {
    kind: String,
    config: String,
    credential_ciphertext: String,
    updated_at: i64,
}

async fn row(db: &Db, space_id: &str) -> ApiResult<Option<Row>> {
    Ok(sqlx::query_as(
        "SELECT kind, config, credential_ciphertext, updated_at FROM secret_sources \
         WHERE space_id = $1",
    )
    .bind(space_id)
    .fetch_optional(db.pool())
    .await?)
}

/// The space's external source, or `None` when its secrets are local.
///
/// A source whose settings no longer parse, or whose credential no longer decrypts, is an error
/// rather than a fall back to local secrets: agents would otherwise start without them.
pub(super) async fn external(
    db: &Db,
    cipher: &Cipher,
    space_id: &str,
) -> ApiResult<Option<External>> {
    let Some(row) = row(db, space_id).await? else {
        return Ok(None);
    };
    let broken = |what: &str| {
        tracing::warn!(%space_id, kind = %row.kind, "secret source {what}");
        ApiError::Unavailable(
            "secret_source_broken",
            "The space's secret manager settings cannot be read by this server. Connect it again \
             in Settings, Secrets."
                .to_owned(),
        )
    };
    match row.kind.as_str() {
        "infisical" => {
            let config = serde_json::from_str(&row.config)
                .map_err(|error| broken(&format!("settings do not parse: {error}")))?;
            let client_secret = cipher
                .decrypt(&credential_aad(space_id), &row.credential_ciphertext)
                .ok_or_else(|| broken("credential does not decrypt with this server key"))?;
            Ok(Some(External::Infisical {
                config,
                client_secret,
            }))
        }
        _ => Err(broken("has an unknown kind")),
    }
}

/// The space's source without its credential.
pub(super) async fn view(db: &Db, space_id: &str) -> ApiResult<SecretSource> {
    let Some(row) = row(db, space_id).await? else {
        return Ok(SecretSource::LOCAL);
    };
    // Infisical is the only external kind. Settings that no longer parse show as `None`, and
    // reading the secrets reports the problem.
    Ok(SecretSource {
        kind: SecretSourceKind::Infisical,
        infisical: serde_json::from_str(&row.config).ok(),
        updated_at: Some(row.updated_at),
    })
}

/// Makes `external` the space's source and deletes its local agent secrets, in one transaction.
/// Returns how many local secrets went.
pub(super) async fn save(
    db: &Db,
    cipher: &Cipher,
    space_id: &str,
    external: &External,
    now: i64,
) -> ApiResult<u64> {
    let (kind, config, credential) = match external {
        External::Infisical {
            config,
            client_secret,
        } => (
            "infisical",
            serde_json::to_string(config).map_err(ApiError::internal)?,
            client_secret,
        ),
    };
    let ciphertext = cipher.encrypt(&credential_aad(space_id), credential);
    let mut tx = db.pool().begin().await?;
    sqlx::query(
        "INSERT INTO secret_sources (space_id, kind, config, credential_ciphertext, created_at, \
         updated_at) VALUES ($1, $2, $3, $4, $5, $5) \
         ON CONFLICT (space_id) DO UPDATE SET kind = $2, config = $3, \
         credential_ciphertext = $4, updated_at = $5",
    )
    .bind(space_id)
    .bind(kind)
    .bind(&config)
    .bind(&ciphertext)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    let cleared = super::local::clear_agent_secrets(&mut tx, space_id).await?;
    tx.commit().await?;
    Ok(cleared)
}

/// Goes back to local secrets. `false` when the space had no external source.
pub(super) async fn delete(db: &Db, space_id: &str) -> ApiResult<bool> {
    let result = sqlx::query("DELETE FROM secret_sources WHERE space_id = $1")
        .bind(space_id)
        .execute(db.pool())
        .await?;
    Ok(result.rows_affected() > 0)
}
