//! Spaces: what agents, connectors, secrets and custom providers belong to.
//!
//! People join a space as an owner or a member. Members use everything in it: they make and run
//! agents and turn its connectors on for them. Owners also manage its connectors, secrets,
//! providers, members and invites. Agents only see, and only message, agents of their own space.
//!
//! A person reaches a space's things only through a membership; anything else is reported as not
//! found, so ids of other spaces leak nothing.

pub(crate) mod invites;
mod routes;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use routes::router;

use crate::auth::CurrentUser;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

/// What someone may do in a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpaceRole {
    /// Manages the space, its members, connectors, secrets and providers.
    Owner,
    /// Uses the space: makes and runs agents with its connectors and providers.
    Member,
}

impl SpaceRole {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
        }
    }

    pub(crate) fn parse(value: &str) -> Self {
        if value == "owner" {
            Self::Owner
        } else {
            Self::Member
        }
    }
}

/// A space, as the signed-in person sees it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Space {
    pub id: String,
    pub name: String,
    /// The signed-in person's role in it.
    pub role: SpaceRole,
    /// How many people belong to it.
    pub member_count: i64,
    /// Milliseconds since the Unix epoch.
    pub created_at: i64,
}

#[derive(sqlx::FromRow)]
struct SpaceRow {
    id: String,
    name: String,
    role: String,
    member_count: i64,
    created_at: i64,
}

impl From<SpaceRow> for Space {
    fn from(row: SpaceRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            role: SpaceRole::parse(&row.role),
            member_count: row.member_count,
            created_at: row.created_at,
        }
    }
}

/// The columns [`SpaceRow`] reads, for a query over `spaces s JOIN space_members m` (the person's
/// own membership), as a literal for `concat!`.
macro_rules! space_columns {
    () => {
        "s.id, s.name, m.role, s.created_at, \
         (SELECT COUNT(*) FROM space_members c WHERE c.space_id = s.id) AS member_count"
    };
}

/// The name a person's first space gets.
pub const PERSONAL_SPACE_NAME: &str = "Personal";

pub(crate) fn validate_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiError::BadRequest(
            "invalid_space_name",
            "Enter a name of 1 to 100 characters.".into(),
        ));
    }
    Ok(name.to_owned())
}

/// `user_id`'s role in the space, or `None` when they do not belong to it.
pub(crate) async fn role(db: &Db, user_id: &str, space_id: &str) -> ApiResult<Option<SpaceRole>> {
    let role: Option<String> =
        sqlx::query_scalar("SELECT role FROM space_members WHERE space_id = $1 AND user_id = $2")
            .bind(space_id)
            .bind(user_id)
            .fetch_optional(db.pool())
            .await?;
    Ok(role.as_deref().map(SpaceRole::parse))
}

/// The signed-in person's role in the space.
///
/// # Errors
///
/// [`ApiError::NotFound`] when they do not belong to it.
pub(crate) async fn require_member(
    db: &Db,
    current: &CurrentUser,
    space_id: &str,
) -> ApiResult<SpaceRole> {
    role(db, &current.user.id, space_id)
        .await?
        .ok_or(ApiError::NotFound)
}

/// Checks that the signed-in person owns the space.
///
/// # Errors
///
/// [`ApiError::NotFound`] when they do not belong to it, [`ApiError::Forbidden`] when they are
/// only a member.
pub(crate) async fn require_owner(db: &Db, current: &CurrentUser, space_id: &str) -> ApiResult<()> {
    match require_member(db, current, space_id).await? {
        SpaceRole::Owner => Ok(()),
        SpaceRole::Member => Err(ApiError::Forbidden),
    }
}

/// The spaces `user_id` belongs to, by name.
pub(crate) async fn list_for(db: &Db, user_id: &str) -> ApiResult<Vec<Space>> {
    let rows: Vec<SpaceRow> = sqlx::query_as(concat!(
        "SELECT ",
        space_columns!(),
        " FROM spaces s JOIN space_members m ON m.space_id = s.id WHERE m.user_id = $1 \
         ORDER BY s.name, s.created_at"
    ))
    .bind(user_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// One space as `user_id` sees it.
pub(crate) async fn get_for(db: &Db, user_id: &str, space_id: &str) -> ApiResult<Space> {
    let row: Option<SpaceRow> = sqlx::query_as(concat!(
        "SELECT ",
        space_columns!(),
        " FROM spaces s JOIN space_members m ON m.space_id = s.id \
         WHERE m.user_id = $1 AND s.id = $2"
    ))
    .bind(user_id)
    .bind(space_id)
    .fetch_optional(db.pool())
    .await?;
    row.map(Into::into).ok_or(ApiError::NotFound)
}

/// Makes a space with `owner_id` as its first owner.
pub(crate) async fn create(db: &Db, name: &str, owner_id: &str) -> ApiResult<Space> {
    let id = uuid::Uuid::now_v7().to_string();
    let now = now_millis();
    let mut tx = db.pool().begin().await?;
    sqlx::query(
        "INSERT INTO spaces (id, name, computer_provider, created_at, updated_at) \
         VALUES ($1, $2, NULL, $3, $3)",
    )
    .bind(&id)
    .bind(name)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO space_members (space_id, user_id, role, created_at) VALUES ($1, $2, $3, $4)",
    )
    .bind(&id)
    .bind(owner_id)
    .bind(SpaceRole::Owner.as_str())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Space {
        id,
        name: name.to_owned(),
        role: SpaceRole::Owner,
        member_count: 1,
        created_at: now,
    })
}

/// Adds `user_id` to the space. Someone who already belongs to it keeps their role.
pub(crate) async fn add_member(
    db: &Db,
    space_id: &str,
    user_id: &str,
    role: SpaceRole,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO space_members (space_id, user_id, role, created_at) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (space_id, user_id) DO NOTHING",
    )
    .bind(space_id)
    .bind(user_id)
    .bind(role.as_str())
    .bind(now_millis())
    .execute(db.pool())
    .await?;
    Ok(())
}

/// How many owners the space has.
async fn owner_count(db: &Db, space_id: &str) -> ApiResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_members WHERE space_id = $1 AND role = 'owner'",
    )
    .bind(space_id)
    .fetch_one(db.pool())
    .await?)
}

/// Refuses changes that would leave the space without an owner.
async fn keep_an_owner(db: &Db, space_id: &str, user_id: &str) -> ApiResult<()> {
    let is_owner = role(db, user_id, space_id).await? == Some(SpaceRole::Owner);
    if is_owner && owner_count(db, space_id).await? <= 1 {
        return Err(ApiError::Conflict(
            "last_owner",
            "A space needs at least one owner. Make someone else an owner first.".into(),
        ));
    }
    Ok(())
}

/// Whether the space still has agents.
async fn has_agents(db: &Db, space_id: &str) -> ApiResult<bool> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE space_id = $1")
        .bind(space_id)
        .fetch_one(db.pool())
        .await?;
    Ok(count > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_round_trip() {
        for role in [SpaceRole::Owner, SpaceRole::Member] {
            assert_eq!(SpaceRole::parse(role.as_str()), role);
        }
    }

    #[test]
    fn validates_names() {
        assert_eq!(validate_name("  Team ").unwrap(), "Team");
        assert!(validate_name(" ").is_err());
        assert!(validate_name(&"x".repeat(101)).is_err());
    }
}
