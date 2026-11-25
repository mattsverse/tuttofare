use serde::Serialize;
use utoipa::ToSchema;

use super::CurrentUser;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

/// Only refresh `last_seen_at` once a minute, so reads do not turn into writes.
const LAST_SEEN_RESOLUTION_MS: i64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Member,
}

impl Role {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Member => "member",
        }
    }

    fn parse(value: &str) -> Self {
        if value == "admin" {
            Self::Admin
        } else {
            Self::Member
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: Role,
    /// Milliseconds since the Unix epoch.
    pub created_at: i64,
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: String,
    email: String,
    name: String,
    role: String,
    created_at: i64,
}

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        Self {
            id: row.id,
            email: row.email,
            name: row.name,
            role: Role::parse(&row.role),
            created_at: row.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub(super) struct SessionInfo {
    pub id: String,
    pub user_agent: Option<String>,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub expires_at: i64,
    /// The session this request was made with.
    pub current: bool,
}

#[derive(sqlx::FromRow)]
struct SessionRow {
    id: String,
    user_agent: Option<String>,
    created_at: i64,
    last_seen_at: i64,
    expires_at: i64,
}

pub(super) fn normalize_email(email: &str) -> ApiResult<String> {
    let email = email.trim().to_lowercase();
    let valid = email.len() <= 254
        && email
            .split_once('@')
            .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'));
    if valid {
        Ok(email)
    } else {
        Err(ApiError::BadRequest(
            "invalid_email",
            "Enter a valid email address.".into(),
        ))
    }
}

pub(super) async fn user_count(db: &Db) -> ApiResult<i64> {
    Ok(sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(db.pool())
        .await?)
}

pub(super) async fn create_user(
    db: &Db,
    email: &str,
    name: &str,
    password_hash: &str,
    role: Role,
) -> ApiResult<User> {
    let user = User {
        id: uuid::Uuid::now_v7().to_string(),
        email: email.to_owned(),
        name: name.to_owned(),
        role,
        created_at: now_millis(),
    };
    let result = sqlx::query(
        "INSERT INTO users (id, email, name, password_hash, role, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(&user.id)
    .bind(&user.email)
    .bind(&user.name)
    .bind(password_hash)
    .bind(role.as_str())
    .bind(user.created_at)
    .execute(db.pool())
    .await;
    match result {
        Ok(_) => Ok(user),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => Err(
            ApiError::Conflict("email_taken", "That email is already in use.".into()),
        ),
        Err(error) => Err(error.into()),
    }
}

/// Deletes an account that was just made, when what it was made for failed.
pub(super) async fn delete_user(db: &Db, id: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// The user's id and password hash, for sign-in.
pub(super) async fn credentials(db: &Db, email: &str) -> ApiResult<Option<(String, String)>> {
    Ok(
        sqlx::query_as("SELECT id, password_hash FROM users WHERE email = $1")
            .bind(email)
            .fetch_optional(db.pool())
            .await?,
    )
}

pub(super) async fn user_by_id(db: &Db, id: &str) -> ApiResult<User> {
    let row: UserRow =
        sqlx::query_as("SELECT id, email, name, role, created_at FROM users WHERE id = $1")
            .bind(id)
            .fetch_optional(db.pool())
            .await?
            .ok_or(ApiError::NotFound)?;
    Ok(row.into())
}

pub(super) async fn create_session(
    db: &Db,
    user_id: &str,
    token_hash: &str,
    user_agent: Option<&str>,
    ttl_ms: i64,
) -> ApiResult<()> {
    let now = now_millis();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, user_agent, created_at, last_seen_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $5, $6)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(user_id)
    .bind(token_hash)
    .bind(user_agent.map(|agent| agent.chars().take(512).collect::<String>()))
    .bind(now)
    .bind(now + ttl_ms)
    .execute(db.pool())
    .await?;
    Ok(())
}

pub(super) async fn authenticate(db: &Db, token_hash: &str) -> ApiResult<Option<CurrentUser>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        session_id: String,
        last_seen_at: i64,
        #[sqlx(flatten)]
        user: UserRow,
    }
    let now = now_millis();
    let row: Option<Row> = sqlx::query_as(
        "SELECT s.id AS session_id, s.last_seen_at, u.id, u.email, u.name, u.role, u.created_at \
         FROM sessions s JOIN users u ON u.id = s.user_id \
         WHERE s.token_hash = $1 AND s.expires_at > $2",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(db.pool())
    .await?;
    let Some(row) = row else { return Ok(None) };
    if now - row.last_seen_at > LAST_SEEN_RESOLUTION_MS {
        sqlx::query("UPDATE sessions SET last_seen_at = $1 WHERE id = $2")
            .bind(now)
            .bind(&row.session_id)
            .execute(db.pool())
            .await?;
    }
    Ok(Some(CurrentUser {
        user: row.user.into(),
        session_id: row.session_id,
    }))
}

pub(super) async fn list_sessions(db: &Db, current: &CurrentUser) -> ApiResult<Vec<SessionInfo>> {
    let rows: Vec<SessionRow> = sqlx::query_as(
        "SELECT id, user_agent, created_at, last_seen_at, expires_at FROM sessions \
         WHERE user_id = $1 AND expires_at > $2 ORDER BY last_seen_at DESC",
    )
    .bind(&current.user.id)
    .bind(now_millis())
    .fetch_all(db.pool())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| SessionInfo {
            current: row.id == current.session_id,
            id: row.id,
            user_agent: row.user_agent,
            created_at: row.created_at,
            last_seen_at: row.last_seen_at,
            expires_at: row.expires_at,
        })
        .collect())
}

/// Deletes one of `user_id`'s sessions. Returns false when there was none with that id.
pub(super) async fn delete_session(db: &Db, user_id: &str, session_id: &str) -> ApiResult<bool> {
    let result = sqlx::query("DELETE FROM sessions WHERE id = $1 AND user_id = $2")
        .bind(session_id)
        .bind(user_id)
        .execute(db.pool())
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Deletes every session past its expiry. Returns how many.
///
/// # Errors
///
/// When the database fails.
pub async fn delete_expired_sessions(db: &Db) -> ApiResult<u64> {
    let result = sqlx::query("DELETE FROM sessions WHERE expires_at <= $1")
        .bind(now_millis())
        .execute(db.pool())
        .await?;
    Ok(result.rows_affected())
}
