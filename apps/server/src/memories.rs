//! Memories: notes an agent keeps for itself across conversations, such as what a person prefers
//! or where things are.
//!
//! Each agent keeps its memories in its own SQLite file, `<agents_dir>/<id>/memories.db`, beside
//! its pi sessions, whatever database the server uses. The file goes when the agent is deleted,
//! moves with the agent's directory, and is searched with SQLite's FTS5 full-text index.
//!
//! Agents write their memories with the `remember`, `update_memory` and `forget` tools and search
//! them with `recall` (see [`crate::agents::tools`]). At each start, an agent's system prompt lists
//! its pinned memories and its latest ones ([`Memories::prompt`]). People only read them.

mod routes;

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};
use utoipa::ToSchema;

pub use routes::router;

use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

static MIGRATIONS: Migrator = sqlx::migrate!("migrations/memories");

/// The memory file in an agent's directory.
pub const FILE: &str = "memories.db";
/// The longest memory, in bytes.
const MAX_CONTENT: usize = 4 * 1024;
/// The most bytes an agent's pinned memories take in its system prompt together, each line with
/// its id: all of them go there.
const MAX_PINNED: usize = 8 * 1024;
/// What a pinned memory's line in the system prompt adds to its content: `\n- [<uuid>] (pinned) `.
const PINNED_LINE: usize = "\n- [] (pinned) ".len() + 36;
/// The most memories `recall` returns.
pub const MAX_RECALL: i64 = 50;
/// How many memories `recall` returns when the agent does not say.
pub const DEFAULT_RECALL: i64 = 10;
/// The most memories the web app lists.
const MAX_LIST: i64 = 1000;
/// How many unpinned memories the system prompt lists, newest first.
const PROMPT_RECENT: i64 = 20;
/// The most bytes of unpinned memories the system prompt lists.
const PROMPT_BUDGET: usize = 8 * 1024;

/// A memory of an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Memory {
    pub id: String,
    /// What the agent wrote down.
    pub content: String,
    /// Pinned memories are always in the agent's system prompt.
    pub pinned: bool,
    /// Epoch milliseconds.
    pub created_at: i64,
    /// Epoch milliseconds.
    pub updated_at: i64,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    content: String,
    pinned: i64,
    created_at: i64,
    updated_at: i64,
}

impl From<Row> for Memory {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            content: row.content,
            pinned: row.pinned != 0,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// Opens agents' memory files on first use and keeps them open.
#[derive(Debug)]
pub struct Memories {
    agents_dir: PathBuf,
    files: tokio::sync::Mutex<Files>,
}

#[derive(Debug, Default)]
struct Files {
    open: HashMap<String, SqlitePool>,
    /// Agents being or already deleted: their files are never opened again.
    deleted: HashSet<String>,
}

impl Memories {
    #[must_use]
    pub fn new(agents_dir: PathBuf) -> Self {
        Self {
            agents_dir,
            files: tokio::sync::Mutex::default(),
        }
    }

    /// The agent's memory file, opened and migrated. With `create` false, `None` when the agent
    /// has none yet.
    #[expect(
        clippy::significant_drop_tightening,
        reason = "held while the file opens, so it is opened and migrated once, and never once \
                  `close` has begun"
    )]
    async fn pool(&self, agent_id: &str, create: bool) -> ApiResult<Option<SqlitePool>> {
        let mut files = self.files.lock().await;
        if files.deleted.contains(agent_id) {
            return Err(ApiError::NotFound);
        }
        if let Some(pool) = files.open.get(agent_id) {
            return Ok(Some(pool.clone()));
        }
        let dir = self.agents_dir.join(agent_id);
        let file = dir.join(FILE);
        if !create
            && !tokio::fs::try_exists(&file)
                .await
                .map_err(ApiError::internal)?
        {
            return Ok(None);
        }
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(ApiError::internal)?;
        let options = SqliteConnectOptions::new()
            .filename(&file)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            // One at a time: checking the pinned total and saving happen together.
            .max_connections(1)
            .min_connections(0)
            // Agents that stay quiet hold no open files.
            .idle_timeout(Duration::from_mins(5))
            .connect_with(options)
            .await?;
        MIGRATIONS.run(&pool).await.map_err(ApiError::internal)?;
        files.open.insert(agent_id.to_owned(), pool.clone());
        Ok(Some(pool))
    }

    /// Closes the deleted agent's memory file for good, before its directory is removed. Waits
    /// for calls already using it; later ones fail instead of opening it again.
    pub async fn close(&self, agent_id: &str) {
        let pool = {
            let mut files = self.files.lock().await;
            files.deleted.insert(agent_id.to_owned());
            files.open.remove(agent_id)
        };
        if let Some(pool) = pool {
            pool.close().await;
        }
    }

    /// Saves a new memory.
    ///
    /// # Errors
    ///
    /// When the content is empty or too long, pinning it would exceed the pinned total, or the
    /// file cannot be written.
    pub async fn remember(&self, agent_id: &str, content: &str, pinned: bool) -> ApiResult<Memory> {
        let content = validate(content)?;
        let pool = self.writable(agent_id).await?;
        let now = now_millis();
        let memory = Memory {
            id: uuid::Uuid::now_v7().to_string(),
            content,
            pinned,
            created_at: now,
            updated_at: now,
        };
        let mut tx = pool.begin().await?;
        if pinned {
            check_pinned(&mut tx, "", &memory.content).await?;
        }
        sqlx::query(
            "INSERT INTO memories (id, content, pinned, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&memory.id)
        .bind(&memory.content)
        .bind(i64::from(memory.pinned))
        .bind(memory.created_at)
        .bind(memory.updated_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(memory)
    }

    /// Changes a memory's content or whether it is pinned. `None` keeps a value.
    ///
    /// # Errors
    ///
    /// [`ApiError::NotFound`] when there is no such memory; when the content is empty or too long,
    /// or pinning it would exceed the pinned total.
    pub async fn update(
        &self,
        agent_id: &str,
        id: &str,
        content: Option<&str>,
        pinned: Option<bool>,
    ) -> ApiResult<Memory> {
        let content = content.map(validate).transpose()?;
        let id = id.trim();
        let pool = self
            .pool(agent_id, false)
            .await?
            .ok_or(ApiError::NotFound)?;
        let mut tx = pool.begin().await?;
        let current: Option<Row> = sqlx::query_as(
            "SELECT id, content, pinned, created_at, updated_at FROM memories WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let current = current.ok_or(ApiError::NotFound)?;
        let mut memory = Memory::from(current);
        if let Some(content) = content {
            memory.content = content;
        }
        if let Some(pinned) = pinned {
            memory.pinned = pinned;
        }
        memory.updated_at = now_millis();
        if memory.pinned {
            check_pinned(&mut tx, id, &memory.content).await?;
        }
        sqlx::query("UPDATE memories SET content = $1, pinned = $2, updated_at = $3 WHERE id = $4")
            .bind(&memory.content)
            .bind(i64::from(memory.pinned))
            .bind(memory.updated_at)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(memory)
    }

    /// Deletes a memory.
    ///
    /// # Errors
    ///
    /// [`ApiError::NotFound`] when there is no such memory.
    pub async fn forget(&self, agent_id: &str, id: &str) -> ApiResult<()> {
        let pool = self
            .pool(agent_id, false)
            .await?
            .ok_or(ApiError::NotFound)?;
        let deleted = sqlx::query("DELETE FROM memories WHERE id = $1")
            .bind(id.trim())
            .execute(&pool)
            .await?
            .rows_affected();
        if deleted == 0 {
            return Err(ApiError::NotFound);
        }
        Ok(())
    }

    /// Up to `limit` memories matching `query`, best match first. Without words to look for,
    /// pinned memories then the latest ones.
    ///
    /// # Errors
    ///
    /// When the file cannot be read.
    pub async fn search(&self, agent_id: &str, query: &str, limit: i64) -> ApiResult<Vec<Memory>> {
        let Some(pool) = self.pool(agent_id, false).await? else {
            return Ok(Vec::new());
        };
        let rows: Vec<Row> = match match_expression(query) {
            Some(expression) => {
                sqlx::query_as(
                    "SELECT m.id, m.content, m.pinned, m.created_at, m.updated_at \
                     FROM memories m JOIN memories_fts ON memories_fts.rowid = m.seq \
                     WHERE memories_fts MATCH $1 ORDER BY memories_fts.rank LIMIT $2"
                )
                .bind(expression)
                .bind(limit)
                .fetch_all(&pool)
                .await?
            }
            None => {
                sqlx::query_as(
                    "SELECT id, content, pinned, created_at, updated_at FROM memories ORDER BY pinned DESC, updated_at DESC, seq DESC \
                     LIMIT $1"
                )
                .bind(limit)
                .fetch_all(&pool)
                .await?
            }
        };
        Ok(rows.into_iter().map(Memory::from).collect())
    }

    /// What the agent's system prompt says about its memories: how to keep them, its pinned
    /// memories and its latest ones.
    ///
    /// # Errors
    ///
    /// When the file cannot be read.
    pub async fn prompt(&self, agent_id: &str) -> ApiResult<String> {
        let mut prompt = String::from(
            "## Your memory\n\nYou keep long-term memories that outlast this conversation: save \
             what you will need again with `remember`, look things up with `recall`, and correct \
             or remove them with `update_memory` and `forget`.",
        );
        let Some(pool) = self.pool(agent_id, false).await? else {
            prompt.push_str(" You have no memories yet.");
            return Ok(prompt);
        };
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
            .fetch_one(&pool)
            .await?;
        if total == 0 {
            prompt.push_str(" You have no memories yet.");
            return Ok(prompt);
        }
        let pinned: Vec<Row> = sqlx::query_as(
            "SELECT id, content, pinned, created_at, updated_at FROM memories WHERE pinned != 0 ORDER BY updated_at DESC, seq DESC"
        )
        .fetch_all(&pool)
        .await?;
        let recent: Vec<Row> = sqlx::query_as(
            "SELECT id, content, pinned, created_at, updated_at FROM memories WHERE pinned = 0 \
             ORDER BY updated_at DESC, seq DESC LIMIT $1",
        )
        .bind(PROMPT_RECENT)
        .fetch_all(&pool)
        .await?;
        writeln!(
            prompt,
            " You have {total} {}. These are your pinned ones and your latest ones, as of when \
             this conversation started; `recall` searches them all.",
            if total == 1 { "memory" } else { "memories" },
        )
        .map_err(ApiError::internal)?;
        let line = |row: &Row| {
            format!(
                "\n- [{}]{} {}",
                row.id,
                if row.pinned == 0 { "" } else { " (pinned)" },
                row.content.replace('\n', " "),
            )
        };
        // Every pinned memory: saving keeps their total small.
        for row in &pinned {
            prompt.push_str(&line(row));
        }
        let mut used = 0;
        for row in &recent {
            let line = line(row);
            if used + line.len() > PROMPT_BUDGET {
                prompt.push_str("\n- … more: use `recall`.");
                break;
            }
            used += line.len();
            prompt.push_str(&line);
        }
        Ok(prompt)
    }

    async fn writable(&self, agent_id: &str) -> ApiResult<SqlitePool> {
        self.pool(agent_id, true)
            .await?
            .ok_or_else(|| ApiError::internal("the memory file could not be created"))
    }
}

/// The memory content, trimmed, when it is neither empty nor too long.
fn validate(content: &str) -> ApiResult<String> {
    let content = content.trim();
    if content.is_empty() {
        return Err(ApiError::BadRequest(
            "invalid_memory",
            "Write what to remember.".into(),
        ));
    }
    if content.len() > MAX_CONTENT {
        return Err(ApiError::BadRequest(
            "invalid_memory",
            format!(
                "A memory holds up to {MAX_CONTENT} bytes. Split it, or keep only what you need."
            ),
        ));
    }
    Ok(content.to_owned())
}

/// Refuses pinning `content` when the agent's pinned memories, with it and without `except_id`,
/// would take more than [`MAX_PINNED`] bytes of its system prompt.
async fn check_pinned(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    except_id: &str,
    content: &str,
) -> ApiResult<()> {
    let others: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(LENGTH(CAST(content AS BLOB)) + $2), 0) FROM memories \
         WHERE pinned != 0 AND id != $1",
    )
    .bind(except_id)
    .bind(i64::try_from(PINNED_LINE).map_err(ApiError::internal)?)
    .fetch_one(&mut **tx)
    .await?;
    let others = usize::try_from(others).map_err(ApiError::internal)?;
    if others + PINNED_LINE + content.len() > MAX_PINNED {
        return Err(ApiError::BadRequest(
            "too_many_pinned",
            format!(
                "Your pinned memories may take up to {MAX_PINNED} bytes of your system prompt \
                 together, each with about {PINNED_LINE} bytes for its id, and yours take \
                 {others}. Unpin, merge or shorten some with update_memory and forget, or save \
                 this unpinned."
            ),
        ));
    }
    Ok(())
}

/// An FTS5 query matching any of the words of `query`, each quoted so that nothing the agent or
/// person types is read as FTS5 syntax. `None` when it has no words.
fn match_expression(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| format!("\"{word}\""))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memories() -> (tempfile::TempDir, Memories) {
        let dir = tempfile::tempdir().unwrap();
        let memories = Memories::new(dir.path().to_path_buf());
        (dir, memories)
    }

    #[test]
    fn match_expression_quotes_words() {
        assert_eq!(match_expression("  "), None);
        assert_eq!(
            match_expression("deploy \"prod\" OR NEAR(x)"),
            Some("\"deploy\" OR \"prod\" OR \"OR\" OR \"NEAR\" OR \"x\"".to_owned())
        );
    }

    #[tokio::test]
    async fn remember_recall_update_forget() {
        let (_dir, memories) = memories();
        assert_eq!(memories.search("a", "", 10).await.unwrap(), []);
        let deploy = memories
            .remember("a", "Deploys run from the release branch.", false)
            .await
            .unwrap();
        let tea = memories
            .remember("a", "The person drinks green tea.", true)
            .await
            .unwrap();

        // Stemming: "deploying" finds "Deploys".
        let found = memories.search("a", "deploying", 10).await.unwrap();
        assert_eq!(found, vec![deploy.clone()]);
        // Pinned first without words.
        let all = memories.search("a", "", 10).await.unwrap();
        assert_eq!(
            all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [tea.id.as_str(), deploy.id.as_str()]
        );
        // Other agents have their own.
        assert_eq!(memories.search("b", "tea", 10).await.unwrap(), []);

        let changed = memories
            .update("a", &deploy.id, Some("Deploys run from main."), None)
            .await
            .unwrap();
        assert_eq!(changed.content, "Deploys run from main.");
        assert!(!changed.pinned);
        assert_eq!(memories.search("a", "release", 10).await.unwrap(), []);
        assert_eq!(memories.search("a", "main", 10).await.unwrap().len(), 1);

        let prompt = memories.prompt("a").await.unwrap();
        assert!(
            prompt.contains(&format!("- [{}] (pinned) The person drinks", tea.id)),
            "{prompt}"
        );
        assert!(prompt.contains("You have 2 memories"), "{prompt}");

        memories.forget("a", &tea.id).await.unwrap();
        assert!(matches!(
            memories.forget("a", &tea.id).await,
            Err(ApiError::NotFound)
        ));
        assert!(matches!(
            memories.remember("a", " ", false).await,
            Err(ApiError::BadRequest(..))
        ));
    }

    #[tokio::test]
    async fn pinned_memories_stay_within_their_total_and_all_reach_the_prompt() {
        let (_dir, memories) = memories();
        // Two memories that, with their lines, fill the pinned total exactly.
        let half = |c: char| c.to_string().repeat(MAX_PINNED / 2 - PINNED_LINE);
        let first = memories.remember("a", &half('a'), true).await.unwrap();
        let second = memories.remember("a", &half('b'), true).await.unwrap();
        // The total is reached: no more pinned, but unpinned is fine.
        assert!(matches!(
            memories.remember("a", "x", true).await,
            Err(ApiError::BadRequest("too_many_pinned", _))
        ));
        let loose = memories.remember("a", "one more", false).await.unwrap();
        assert!(matches!(
            memories.update("a", &loose.id, None, Some(true)).await,
            Err(ApiError::BadRequest("too_many_pinned", _))
        ));
        // Rewriting a pinned memory counts it once.
        memories
            .update("a", &first.id, Some(&half('c')), None)
            .await
            .unwrap();

        let prompt = memories.prompt("a").await.unwrap();
        let pinned = [(&first.id, half('c')), (&second.id, half('b'))]
            .map(|(id, content)| format!("\n- [{id}] (pinned) {content}"));
        for line in &pinned {
            assert!(prompt.contains(line.as_str()));
        }
        assert_eq!(pinned.iter().map(String::len).sum::<usize>(), MAX_PINNED);
        assert!(prompt.contains(&format!("- [{}] one more", loose.id)));
    }

    #[tokio::test]
    async fn many_short_pins_stay_within_the_total() {
        let (_dir, memories) = memories();
        let mut pinned = 0;
        while memories.remember("a", "x", true).await.is_ok() {
            pinned += 1;
        }
        assert_eq!(pinned, MAX_PINNED / (PINNED_LINE + 1));
        let prompt = memories.prompt("a").await.unwrap();
        let lines: usize = prompt
            .split_inclusive('\n')
            .filter(|line| line.contains("(pinned)"))
            .map(str::len)
            .sum();
        assert!(lines <= MAX_PINNED, "{lines}");
    }

    #[tokio::test]
    async fn a_deleted_agents_file_is_never_opened_again() {
        let (dir, memories) = memories();
        let memories = std::sync::Arc::new(memories);
        memories.remember("a", "before", false).await.unwrap();
        let calls: Vec<_> = (0..20)
            .map(|i| {
                let memories = std::sync::Arc::clone(&memories);
                tokio::spawn(async move {
                    if i % 2 == 0 {
                        memories.remember("a", "late", false).await.map(|_| ())
                    } else {
                        memories.search("a", "", 10).await.map(|_| ())
                    }
                })
            })
            .collect();
        memories.close("a").await;
        std::fs::remove_dir_all(dir.path().join("a")).unwrap();
        for call in calls {
            // Each call finished before the close, or found the file closed or deleted.
            let outcome = call.await.unwrap();
            assert!(
                matches!(
                    outcome,
                    Ok(()) | Err(ApiError::NotFound | ApiError::Internal(_))
                ),
                "{outcome:?}"
            );
        }
        assert!(!dir.path().join("a").exists());
        assert!(matches!(
            memories.remember("a", "after", false).await,
            Err(ApiError::NotFound)
        ));
        assert!(matches!(
            memories.search("a", "", 10).await,
            Err(ApiError::NotFound)
        ));
    }

    #[tokio::test]
    async fn reading_creates_no_file() {
        let (dir, memories) = memories();
        assert!(
            memories
                .prompt("a")
                .await
                .unwrap()
                .contains("no memories yet")
        );
        assert!(!dir.path().join("a").join(FILE).exists());
    }
}
