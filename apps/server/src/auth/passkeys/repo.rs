use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;
use utoipa::ToSchema;
use webauthn_rs::prelude::Passkey;

use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

/// A passkey someone can sign in with. The key itself never leaves the server.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(super) struct PasskeyInfo {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    /// When it last signed someone in, in milliseconds since the Unix epoch.
    pub last_used_at: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct InfoRow {
    id: String,
    name: String,
    created_at: i64,
    last_used_at: Option<i64>,
}

impl From<InfoRow> for PasskeyInfo {
    fn from(row: InfoRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
        }
    }
}

/// A stored passkey, for checking a sign-in.
pub(super) struct Stored {
    pub id: String,
    pub user_id: String,
    pub passkey: Passkey,
    /// The JSON it was read from, so an update can tell whether another sign-in changed it first.
    json: String,
}

pub(super) fn encode_credential_id(id: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(id)
}

fn parse(json: &str) -> ApiResult<Passkey> {
    serde_json::from_str(json).map_err(ApiError::internal)
}

pub(super) async fn list(db: &Db, user_id: &str) -> ApiResult<Vec<PasskeyInfo>> {
    let rows: Vec<InfoRow> = sqlx::query_as(
        "SELECT id, name, created_at, last_used_at FROM passkeys WHERE user_id = $1 \
         ORDER BY created_at",
    )
    .bind(user_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// The user's passkeys themselves, so a new registration can exclude authenticators already in use.
pub(super) async fn passkeys_of(db: &Db, user_id: &str) -> ApiResult<Vec<Passkey>> {
    let rows: Vec<(String,)> = sqlx::query_as("SELECT passkey FROM passkeys WHERE user_id = $1")
        .bind(user_id)
        .fetch_all(db.pool())
        .await?;
    rows.iter().map(|(json,)| parse(json)).collect()
}

pub(super) async fn create(
    db: &Db,
    user_id: &str,
    name: &str,
    passkey: &Passkey,
) -> ApiResult<PasskeyInfo> {
    let info = PasskeyInfo {
        id: uuid::Uuid::now_v7().to_string(),
        name: name.to_owned(),
        created_at: now_millis(),
        last_used_at: None,
    };
    let result = sqlx::query(
        "INSERT INTO passkeys (id, user_id, credential_id, name, passkey, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(&info.id)
    .bind(user_id)
    .bind(encode_credential_id(passkey.cred_id()))
    .bind(&info.name)
    .bind(serde_json::to_string(passkey).map_err(ApiError::internal)?)
    .bind(info.created_at)
    .execute(db.pool())
    .await;
    match result {
        Ok(_) => Ok(info),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => Err(
            ApiError::Conflict("passkey_exists", "That passkey is already added.".into()),
        ),
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn by_credential_id(db: &Db, credential_id: &[u8]) -> ApiResult<Option<Stored>> {
    let row: Option<(String, String, String)> =
        sqlx::query_as("SELECT id, user_id, passkey FROM passkeys WHERE credential_id = $1")
            .bind(encode_credential_id(credential_id))
            .fetch_optional(db.pool())
            .await?;
    row.map(|(id, user_id, json)| {
        Ok(Stored {
            id,
            user_id,
            passkey: parse(&json)?,
            json,
        })
    })
    .transpose()
}

/// Records a sign-in with `stored`, saving its passkey when the sign-in changed it (a new signature
/// counter). Returns false when another sign-in saved a change first: this one was checked against
/// an old counter, so it must not count, or the counter could go backwards.
pub(super) async fn record_use(db: &Db, stored: &Stored, changed: bool) -> ApiResult<bool> {
    let now = now_millis();
    let result = if changed {
        sqlx::query(
            "UPDATE passkeys SET last_used_at = $1, passkey = $2 WHERE id = $3 AND passkey = $4",
        )
        .bind(now)
        .bind(serde_json::to_string(&stored.passkey).map_err(ApiError::internal)?)
        .bind(&stored.id)
        .bind(&stored.json)
        .execute(db.pool())
        .await?
    } else {
        sqlx::query("UPDATE passkeys SET last_used_at = $1 WHERE id = $2")
            .bind(now)
            .bind(&stored.id)
            .execute(db.pool())
            .await?
    };
    Ok(result.rows_affected() > 0)
}

/// Deletes one of `user_id`'s passkeys. Returns false when there was none with that id.
pub(super) async fn delete(db: &Db, user_id: &str, id: &str) -> ApiResult<bool> {
    let result = sqlx::query("DELETE FROM passkeys WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(db.pool())
        .await?;
    Ok(result.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A passkey as webauthn-rs stores it, from the tests' software authenticator.
    const PASSKEY: &str = r#"{"cred":{"cred_id":"BwcHBwcHBwcHBwcHBwcHBw","cred":{"type_":"ES256","key":{"EC_EC2":{"curve":"SECP256R1","x":"HhhTL9R1TALzBB2cdc6zO4P_2BrHzk_ogsyxyYvFiW4","y":"pGwxHE4v9A3ZajZT5uRURdMt_khuztdcepDGoYiBwKM"}}},"counter":0,"transports":null,"user_verified":true,"backup_eligible":false,"backup_state":false,"registration_policy":"required","extensions":{"cred_protect":"Ignored","hmac_create_secret":"NotRequested","appid":"NotRequested","cred_props":"Ignored"},"attestation":{"data":"None","metadata":"None"},"attestation_format":"none"}}"#;

    async fn db_with_passkey(dir: &std::path::Path) -> Db {
        let db = Db::connect(&format!("sqlite://{}", dir.join("test.db").display()))
            .await
            .unwrap();
        db.migrate().await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, email, name, password_hash, role, created_at) \
             VALUES ('u', 'a@b.co', 'A', 'x', 'admin', 0)",
        )
        .execute(db.pool())
        .await
        .unwrap();
        create(&db, "u", "Laptop", &parse(PASSKEY).unwrap())
            .await
            .unwrap();
        db
    }

    #[tokio::test]
    async fn a_sign_in_checked_against_an_old_counter_does_not_count() {
        let dir = tempfile::tempdir().unwrap();
        let db = db_with_passkey(dir.path()).await;
        let credential_id = parse(PASSKEY).unwrap().cred_id().clone();
        let stale = by_credential_id(&db, &credential_id)
            .await
            .unwrap()
            .unwrap();

        // Another sign-in saves a higher counter after `stale` was read.
        sqlx::query(
            "UPDATE passkeys SET passkey = replace(passkey, '\"counter\":0', '\"counter\":9')",
        )
        .execute(db.pool())
        .await
        .unwrap();
        assert!(
            !record_use(&db, &stale, true).await.unwrap(),
            "a stale save must lose"
        );
        let current = by_credential_id(&db, &credential_id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            current.json.contains("\"counter\":9"),
            "the newer counter stays"
        );

        assert!(
            record_use(&db, &current, true).await.unwrap(),
            "an up-to-date save wins"
        );
        // Without a counter change there is nothing to lose.
        assert!(
            record_use(&db, &stale, false).await.unwrap(),
            "only last_used_at changes"
        );
    }
}
