//! Skills: instructions an agent loads when a task calls for them, in the
//! [Agent Skills](https://agentskills.io/specification) format pi implements.
//!
//! A space keeps a library of skills. People write them in the web app and agents save them with
//! `save_skill` (see [`crate::agents::tools`]); each agent uses the skills turned on for it, and a
//! skill an agent saves is turned on for that agent. An agent may change or delete only the skills
//! it saved, and only once a person approves each save or delete.
//!
//! A person also confirms each use of a skill (Allow, Always allow or Deny), unless someone chose
//! Always allow for it before ([`Skill::always_allowed_at`]). [`EXTENSION`] asks before pi reads a
//! skill's `SKILL.md`, which is how pi loads one. That covers how models load skills, not a model
//! set on reading the file some other way, such as with `bash`.
//!
//! At launch, and whenever its skills change, Tuttofare writes each of an agent's skills to
//! `~/.pi/agent/skills/<name>/SKILL.md` (Tuttofare owns that directory). pi lists each skill's
//! name and description in the system prompt and reads `SKILL.md` when a task calls for it, so a
//! changed body takes effect at once. A running agent also reloads (`/tuttofare-reload`,
//! also from [`EXTENSION`]) to see added, renamed and deleted skills, after its current work if it
//! is busy, instead of restarting.

mod routes;

use std::path::Path;

use serde::Serialize;
use utoipa::ToSchema;

pub use routes::router;

use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

/// The pi extension with the reload command and the confirmation before a skill is used. Written
/// to every agent's extensions.
pub const EXTENSION: &str = include_str!("skills/extension.ts");
/// The command that makes a running pi read its skills and connectors (`mcp.json`) again.
/// `extension.ts` registers it.
pub const RELOAD_COMMAND: &str = "/tuttofare-reload";

const MAX_NAME: usize = 64;
const MAX_DESCRIPTION: usize = 1024;
/// The longest body, in bytes.
const MAX_BODY: usize = 64 * 1024;

/// A skill of a space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema, sqlx::FromRow)]
pub struct Skill {
    pub id: String,
    pub space_id: String,
    /// Lowercase letters, digits and single hyphens, such as `release-notes`. Unique in the space.
    pub name: String,
    /// What the skill does and when to use it. The model reads this to decide whether to load it.
    pub description: String,
    /// The Markdown instructions, without front matter.
    pub body: String,
    /// The agent that saved it, when an agent did. That agent may change or delete it.
    pub created_by_agent_id: Option<String>,
    /// The person who made it, when a person did.
    pub created_by_user_id: Option<String>,
    /// When a person chose Always allow, in epoch milliseconds: agents then use it without asking.
    /// Unset, each use waits for a person to allow it.
    pub always_allowed_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Who makes a skill.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Author<'a> {
    Person(&'a str),
    Agent(&'a str),
}

/// The editable fields of a skill, already validated.
#[derive(Debug, Clone)]
pub(crate) struct SkillFields {
    pub name: String,
    pub description: String,
    pub body: String,
}

impl SkillFields {
    /// Checks and normalizes the fields of a skill.
    ///
    /// # Errors
    ///
    /// When one breaks the Agent Skills rules or is too long.
    pub(crate) fn new(name: &str, description: &str, body: &str) -> ApiResult<Self> {
        Ok(Self {
            name: validate_name(name)?,
            description: validate_description(description)?,
            body: validate_body(body)?,
        })
    }
}

fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::BadRequest("invalid_skill", detail.into())
}

/// Agent Skills names: lowercase letters, digits and hyphens, with no leading, trailing or
/// consecutive hyphens, at most 64 characters.
pub(crate) fn validate_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    let allowed = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if name.is_empty()
        || name.len() > MAX_NAME
        || !allowed
        || name.starts_with('-')
        || name.ends_with('-')
        || name.contains("--")
    {
        return Err(invalid(
            "A skill name uses lowercase letters, digits and single hyphens (not at the start or \
             end), up to 64 characters, such as `release-notes`.",
        ));
    }
    Ok(name.to_owned())
}

fn validate_description(description: &str) -> ApiResult<String> {
    let description = description.trim();
    if description.is_empty() {
        return Err(invalid(
            "Describe what the skill does and when to use it: that is how it gets picked.",
        ));
    }
    if description.chars().count() > MAX_DESCRIPTION {
        return Err(invalid(
            "Keep the description under 1024 characters; put details in the body.",
        ));
    }
    Ok(description.to_owned())
}

fn validate_body(body: &str) -> ApiResult<String> {
    let body = body.trim();
    if body.is_empty() {
        return Err(invalid("Write the skill's instructions."));
    }
    if body.len() > MAX_BODY {
        return Err(invalid("Keep the instructions under 64 KiB."));
    }
    Ok(body.to_owned())
}

/// The skill as pi reads it: front matter, then the body.
#[must_use]
pub fn render(skill: &Skill) -> String {
    // A JSON string is a valid YAML double-quoted scalar, whatever the description holds.
    let description =
        serde_json::to_string(&skill.description).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        "---\nname: {}\ndescription: {description}\n---\n\n{}\n",
        skill.name, skill.body
    )
}

/// Replaces `dir` with one directory per skill, each holding its `SKILL.md`.
///
/// # Errors
///
/// When the files cannot be written.
pub(crate) async fn write_dir(dir: &Path, skills: &[Skill]) -> std::io::Result<()> {
    match tokio::fs::remove_dir_all(dir).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    if skills.is_empty() {
        return Ok(());
    }
    for skill in skills {
        let skill_dir = dir.join(&skill.name);
        tokio::fs::create_dir_all(&skill_dir).await?;
        tokio::fs::write(skill_dir.join("SKILL.md"), render(skill)).await?;
    }
    Ok(())
}

// --- Storage ----------------------------------------------------------------------------------

/// The `skills` columns [`Skill`] reads, as a literal for `concat!`.
macro_rules! columns {
    () => {
        "id, space_id, name, description, body, created_by_agent_id, created_by_user_id, \
         always_allowed_at, created_at, updated_at"
    };
}

/// The space's skills, by name.
pub(crate) async fn list(db: &Db, space_id: &str) -> ApiResult<Vec<Skill>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM skills WHERE space_id = $1 ORDER BY name"
    ))
    .bind(space_id)
    .fetch_all(db.pool())
    .await?)
}

pub(crate) async fn get(db: &Db, id: &str) -> ApiResult<Option<Skill>> {
    Ok(
        sqlx::query_as(concat!("SELECT ", columns!(), " FROM skills WHERE id = $1"))
            .bind(id)
            .fetch_optional(db.pool())
            .await?,
    )
}

pub(crate) async fn get_by_name(db: &Db, space_id: &str, name: &str) -> ApiResult<Option<Skill>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM skills WHERE space_id = $1 AND name = $2"
    ))
    .bind(space_id)
    .bind(name)
    .fetch_optional(db.pool())
    .await?)
}

/// The skills an agent uses, by name.
pub(crate) async fn for_agent(db: &Db, agent_id: &str) -> ApiResult<Vec<Skill>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM skills WHERE id IN \
         (SELECT skill_id FROM agent_skills WHERE agent_id = $1) ORDER BY name"
    ))
    .bind(agent_id)
    .fetch_all(db.pool())
    .await?)
}

fn name_taken(name: &str) -> ApiError {
    ApiError::Conflict(
        "skill_name_taken",
        format!("This space already has a skill named `{name}`."),
    )
}

/// Adds a skill to the space. A skill an agent saves is turned on for that agent.
pub(crate) async fn create(
    db: &Db,
    space_id: &str,
    fields: SkillFields,
    author: Author<'_>,
) -> ApiResult<Skill> {
    let turned_on_for = match author {
        Author::Agent(agent_id) => Some(agent_id),
        Author::Person(_) => None,
    };
    insert(db, space_id, fields, author, turned_on_for).await
}

/// Adds a skill a person made to the space and turns it on for the agent `agent_id`, at once.
pub(crate) async fn create_for_agent(
    db: &Db,
    space_id: &str,
    fields: SkillFields,
    user_id: &str,
    agent_id: &str,
) -> ApiResult<Skill> {
    insert(
        db,
        space_id,
        fields,
        Author::Person(user_id),
        Some(agent_id),
    )
    .await
}

async fn insert(
    db: &Db,
    space_id: &str,
    fields: SkillFields,
    author: Author<'_>,
    turned_on_for: Option<&str>,
) -> ApiResult<Skill> {
    let now = now_millis();
    let (agent_id, user_id) = match author {
        Author::Person(user_id) => (None, Some(user_id.to_owned())),
        Author::Agent(agent_id) => (Some(agent_id.to_owned()), None),
    };
    let skill = Skill {
        id: uuid::Uuid::now_v7().to_string(),
        space_id: space_id.to_owned(),
        name: fields.name,
        description: fields.description,
        body: fields.body,
        created_by_agent_id: agent_id,
        created_by_user_id: user_id,
        always_allowed_at: None,
        created_at: now,
        updated_at: now,
    };
    let mut tx = db.pool().begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO skills (id, space_id, name, description, body, created_by_agent_id, \
         created_by_user_id, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&skill.id)
    .bind(&skill.space_id)
    .bind(&skill.name)
    .bind(&skill.description)
    .bind(&skill.body)
    .bind(&skill.created_by_agent_id)
    .bind(&skill.created_by_user_id)
    .bind(skill.created_at)
    .bind(skill.updated_at)
    .execute(&mut *tx)
    .await;
    match inserted {
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            return Err(name_taken(&skill.name));
        }
        other => other?,
    };
    if let Some(agent_id) = turned_on_for {
        sqlx::query(
            "INSERT INTO agent_skills (agent_id, skill_id, created_at) VALUES ($1, $2, $3)",
        )
        .bind(agent_id)
        .bind(&skill.id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(skill)
}

/// Saves new fields for `skill`.
pub(crate) async fn update(db: &Db, skill: &mut Skill, fields: SkillFields) -> ApiResult<()> {
    let updated_at = now_millis();
    let result = sqlx::query(
        "UPDATE skills SET name = $2, description = $3, body = $4, updated_at = $5 WHERE id = $1",
    )
    .bind(&skill.id)
    .bind(&fields.name)
    .bind(&fields.description)
    .bind(&fields.body)
    .bind(updated_at)
    .execute(db.pool())
    .await;
    match result {
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            return Err(name_taken(&fields.name));
        }
        other => other?,
    };
    skill.name = fields.name;
    skill.description = fields.description;
    skill.body = fields.body;
    skill.updated_at = updated_at;
    Ok(())
}

/// Lets agents use the skill without asking (`allowed`), or makes each use ask again.
pub(crate) async fn set_always_allowed(db: &Db, skill: &mut Skill, allowed: bool) -> ApiResult<()> {
    let at = allowed.then(now_millis);
    sqlx::query("UPDATE skills SET always_allowed_at = $2 WHERE id = $1")
        .bind(&skill.id)
        .bind(at)
        .execute(db.pool())
        .await?;
    skill.always_allowed_at = at;
    Ok(())
}

pub(crate) async fn delete(db: &Db, id: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM skills WHERE id = $1")
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// Ids of the agents that use the skill.
pub(crate) async fn agents_using(db: &Db, skill_id: &str) -> ApiResult<Vec<String>> {
    Ok(
        sqlx::query_scalar("SELECT agent_id FROM agent_skills WHERE skill_id = $1")
            .bind(skill_id)
            .fetch_all(db.pool())
            .await?,
    )
}

pub(crate) async fn ids_for_agent(db: &Db, agent_id: &str) -> ApiResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT skill_id FROM agent_skills WHERE agent_id = $1 ORDER BY skill_id",
    )
    .bind(agent_id)
    .fetch_all(db.pool())
    .await?)
}

pub(crate) async fn set_for_agent(db: &Db, agent_id: &str, skill_ids: &[String]) -> ApiResult<()> {
    let mut tx = db.pool().begin().await?;
    sqlx::query("DELETE FROM agent_skills WHERE agent_id = $1")
        .bind(agent_id)
        .execute(&mut *tx)
        .await?;
    let now = now_millis();
    for skill_id in skill_ids {
        sqlx::query(
            "INSERT INTO agent_skills (agent_id, skill_id, created_at) VALUES ($1, $2, $3)",
        )
        .bind(agent_id)
        .bind(skill_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Gives agent `to` the skills agent `from` uses, such as a new sub-agent its parent's.
pub(crate) async fn copy_agent_skills(db: &Db, from: &str, to: &str) -> ApiResult<()> {
    let ids = ids_for_agent(db, from).await?;
    set_for_agent(db, to, &ids).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_names() {
        for good in ["a", "release-notes", "v2-deploy", &"x".repeat(64)] {
            assert_eq!(validate_name(good).ok().as_deref(), Some(good), "{good}");
        }
        for bad in [
            "",
            "-a",
            "a-",
            "a--b",
            "Release",
            "has space",
            "dots.no",
            &"x".repeat(65),
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn renders_front_matter_safely() {
        let skill = Skill {
            id: "s1".into(),
            space_id: "sp".into(),
            name: "deploy".into(),
            description: "Deploys: the \"app\".\n---\nname: evil".into(),
            body: "# Deploy\n\nRun it.".into(),
            created_by_agent_id: None,
            created_by_user_id: None,
            always_allowed_at: None,
            created_at: 0,
            updated_at: 0,
        };
        assert_eq!(
            render(&skill),
            "---\nname: deploy\ndescription: \"Deploys: the \\\"app\\\".\\n---\\nname: evil\"\n---\n\n# Deploy\n\nRun it.\n"
        );
    }

    #[test]
    fn extension_registers_the_command() {
        let command = RELOAD_COMMAND.trim_start_matches('/');
        assert!(EXTENSION.contains(&format!("const COMMAND = '{command}'")));
    }
}
