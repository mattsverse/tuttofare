//! Secrets kept in this server's database (the `secrets` table), encrypted with the server key.
//!
//! A space without an external source keeps its agents' secrets here. Every space keeps its
//! [`SERVER_ONLY`] secrets here too, whatever its source: they are the server's own state.

use super::{Cipher, SERVER_ONLY, Secret, associated_data};
use crate::db::Db;
use crate::error::ApiResult;
use crate::time::now_millis;

#[derive(sqlx::FromRow)]
struct SecretRow {
    name: String,
    created_at: i64,
    updated_at: i64,
}

/// The space's secrets for agents: every one except the [`SERVER_ONLY`] ones.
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
            created_at: Some(row.created_at),
            updated_at: Some(row.updated_at),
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
        created_at: Some(created_at),
        updated_at: Some(now),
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

/// Deletes the space's secrets for agents, keeping the [`SERVER_ONLY`] ones. Returns how many.
pub(crate) async fn clear_agent_secrets(
    connection: &mut sqlx::AnyConnection,
    space_id: &str,
) -> ApiResult<u64> {
    let mut deleted = 0;
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM secrets WHERE space_id = $1")
        .bind(space_id)
        .fetch_all(&mut *connection)
        .await?;
    for name in names
        .iter()
        .filter(|name| !SERVER_ONLY.contains(&name.as_str()))
    {
        deleted += sqlx::query("DELETE FROM secrets WHERE space_id = $1 AND name = $2")
            .bind(space_id)
            .bind(name)
            .execute(&mut *connection)
            .await?
            .rows_affected();
    }
    Ok(deleted)
}
