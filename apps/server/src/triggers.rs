//! Triggers send an agent a message without a person.
//!
//! They run on a cron schedule, when a webhook URL is called, or when something a watch checks
//! changes ([`watch`]). The agent gets the message like any chat message, queued as a follow-up
//! when busy.

pub mod approval;
pub mod cron;
pub mod header;
mod routes;
pub mod watch;

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::{Any, Executor};
use tokio::sync::Notify;
use utoipa::ToSchema;

pub use routes::{HOOKS_PREFIX, router};

use crate::agents::{self, DesiredState, Supervisor};
use crate::auth::CurrentUser;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::runtime::{Disposition, Streaming};
use crate::time::now_millis;
use cron::Cron;
pub use watch::{Watch, WatchSource};

/// How long a scheduled delivery waits for an agent that is starting or restarting.
const SCHEDULE_WAIT: Duration = Duration::from_secs(60);
/// How long a webhook delivery waits. Shorter: the sender is holding a connection open.
pub const WEBHOOK_WAIT: Duration = Duration::from_secs(10);
/// The scheduler looks at least this often, in case a wake-up was missed.
const MAX_IDLE: Duration = Duration::from_secs(60);
const DUE_BATCH: i64 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    Schedule,
    Webhook,
    /// Checks something on an interval and runs when it changes.
    Watch,
}

impl TriggerKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Schedule => "schedule",
            Self::Webhook => "webhook",
            Self::Watch => "watch",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "webhook" => Self::Webhook,
            "watch" => Self::Watch,
            _ => Self::Schedule,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Trigger {
    pub id: String,
    pub agent_id: String,
    pub name: String,
    pub kind: TriggerKind,
    /// What the agent receives. A webhook appends its request body, a watch what changed.
    pub message: String,
    /// For schedules: 5-field cron, such as `0 9 * * Mon-Fri`.
    pub schedule: Option<String>,
    /// For schedules: IANA time zone, such as `Europe/Rome`.
    pub timezone: Option<String>,
    /// For watches: what to check and how often.
    pub watch: Option<Watch>,
    pub enabled: bool,
    pub next_run_at: Option<i64>,
    pub last_run_at: Option<i64>,
    /// `delivered`, `queued`, `no change`, `baseline recorded`, `skipped: …` or `failed: …`.
    pub last_result: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(sqlx::FromRow)]
struct TriggerRow {
    id: String,
    agent_id: String,
    name: String,
    kind: String,
    message: String,
    schedule: Option<String>,
    timezone: Option<String>,
    watch: Option<String>,
    enabled: i64,
    next_run_at: Option<i64>,
    last_run_at: Option<i64>,
    last_result: Option<String>,
    created_at: i64,
    updated_at: i64,
}

impl From<TriggerRow> for Trigger {
    fn from(row: TriggerRow) -> Self {
        Self {
            id: row.id,
            agent_id: row.agent_id,
            name: row.name,
            kind: TriggerKind::parse(&row.kind),
            message: row.message,
            schedule: row.schedule,
            timezone: row.timezone,
            watch: row
                .watch
                .as_deref()
                .and_then(|watch| serde_json::from_str(watch).ok()),
            enabled: row.enabled != 0,
            next_run_at: row.next_run_at,
            last_run_at: row.last_run_at,
            last_result: row.last_result,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl Trigger {
    fn cron(&self) -> Option<Cron> {
        Cron::parse(self.schedule.as_deref()?, self.timezone.as_deref()?).ok()
    }

    /// When a schedule should next run or a watch next check, from `now`. `None` for webhooks and
    /// disabled triggers.
    fn next_run(&self, now: i64) -> Option<i64> {
        if !self.enabled {
            return None;
        }
        match self.kind {
            TriggerKind::Schedule => self.cron()?.next_after(now),
            TriggerKind::Watch => Some(now + self.watch.as_ref()?.interval_ms()),
            TriggerKind::Webhook => None,
        }
    }
}

// --- Changes ----------------------------------------------------------------------------------

const MAX_MESSAGE: usize = 16 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateTriggerRequest {
    pub name: String,
    pub kind: TriggerKind,
    /// What the agent receives. Required for schedules; for webhooks it precedes the body, for
    /// watches what changed.
    #[serde(default)]
    pub message: String,
    /// Schedules only: 5-field cron. Days of the week by name, such as `0 9 * * Mon-Fri`.
    pub schedule: Option<String>,
    /// Schedules only: IANA time zone. Defaults to UTC.
    pub timezone: Option<String>,
    /// Watches only: what to check and how often.
    pub watch: Option<Watch>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Changes to a trigger. Omitted fields keep their value.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct UpdateTriggerRequest {
    pub name: Option<String>,
    pub message: Option<String>,
    pub schedule: Option<String>,
    pub timezone: Option<String>,
    /// Watches only. A new watch starts over from a fresh baseline.
    pub watch: Option<Watch>,
    pub enabled: Option<bool>,
}

/// The URL of the webhook whose secret token is `token`.
#[must_use]
pub fn webhook_url(config: &crate::config::Config, token: &str) -> String {
    format!("{}{HOOKS_PREFIX}{token}", config.origin)
}

const fn default_true() -> bool {
    true
}

fn validate_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiError::BadRequest(
            "invalid_trigger_name",
            "Enter a name of 1 to 100 characters.".into(),
        ));
    }
    // The name goes in the one-line header of every message the trigger sends (see `header`).
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "invalid_trigger_name",
            "Enter the name on one line.".into(),
        ));
    }
    Ok(name.to_owned())
}

fn validate_message(message: &str, kind: TriggerKind) -> ApiResult<String> {
    let message = message.trim();
    if message.len() > MAX_MESSAGE || (kind == TriggerKind::Schedule && message.is_empty()) {
        return Err(ApiError::BadRequest(
            "invalid_trigger_message",
            "Enter a message of up to 16 KiB for the agent.".into(),
        ));
    }
    Ok(message.to_owned())
}

fn validate_schedule(schedule: &str, timezone: &str) -> ApiResult<()> {
    Cron::parse(schedule, timezone)
        .map(|_| ())
        .map_err(|message| ApiError::BadRequest("invalid_schedule", message))
}

/// Adds a trigger to an agent. Returns the secret token of a new webhook. Callers poke the
/// [`Scheduler`].
pub(crate) async fn create(
    db: &Db,
    agent_id: &str,
    request: CreateTriggerRequest,
) -> ApiResult<(Trigger, Option<String>)> {
    let trigger = prepare(db, agent_id, request).await?;
    let token = (trigger.kind == TriggerKind::Webhook).then(crate::auth::new_token);
    insert(
        db.pool(),
        &trigger,
        token.as_deref().map(crate::auth::hash_token).as_deref(),
    )
    .await?;
    Ok((trigger, token))
}

/// The trigger `request` would add to the agent, checked but not saved.
pub(crate) async fn prepare(
    db: &Db,
    agent_id: &str,
    request: CreateTriggerRequest,
) -> ApiResult<Trigger> {
    let name = validate_name(&request.name)?;
    let message = validate_message(&request.message, request.kind)?;
    let watch = match (request.kind, request.watch) {
        (TriggerKind::Watch, Some(watch)) => Some(validate_watch(db, agent_id, watch).await?),
        (TriggerKind::Watch, None) => {
            return Err(ApiError::BadRequest(
                "invalid_watch",
                "Say what the watch checks.".into(),
            ));
        }
        _ => None,
    };
    let (schedule, timezone) = match request.kind {
        TriggerKind::Schedule => {
            let schedule = request
                .schedule
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned();
            let timezone = request
                .timezone
                .as_deref()
                .unwrap_or("UTC")
                .trim()
                .to_owned();
            validate_schedule(&schedule, &timezone)?;
            (Some(schedule), Some(timezone))
        }
        TriggerKind::Webhook | TriggerKind::Watch => (None, None),
    };
    let now = now_millis();
    let mut trigger = Trigger {
        id: uuid::Uuid::now_v7().to_string(),
        agent_id: agent_id.to_owned(),
        name,
        kind: request.kind,
        message,
        schedule,
        timezone,
        watch,
        enabled: request.enabled,
        next_run_at: None,
        last_run_at: None,
        last_result: None,
        created_at: now,
        updated_at: now,
    };
    // A watch checks at once, to record what it starts from.
    trigger.next_run_at = if trigger.kind == TriggerKind::Watch && trigger.enabled {
        Some(now)
    } else {
        trigger.next_run(now)
    };
    Ok(trigger)
}

/// Applies `request` to `trigger` and saves it. Callers poke the [`Scheduler`].
pub(crate) async fn change(
    db: &Db,
    trigger: &mut Trigger,
    request: UpdateTriggerRequest,
) -> ApiResult<()> {
    let rewatch = revise(db, trigger, request).await?;
    update(db.pool(), trigger, rewatch, None).await.map(|_| ())
}

/// Applies `request` to `trigger` without saving it. True when the watch changed, so its
/// snapshot must start over.
pub(crate) async fn revise(
    db: &Db,
    trigger: &mut Trigger,
    request: UpdateTriggerRequest,
) -> ApiResult<bool> {
    if let Some(name) = request.name {
        trigger.name = validate_name(&name)?;
    }
    if let Some(message) = request.message {
        trigger.message = validate_message(&message, trigger.kind)?;
    }
    if trigger.kind == TriggerKind::Schedule {
        if let Some(schedule) = request.schedule {
            trigger.schedule = Some(schedule.trim().to_owned());
        }
        if let Some(timezone) = request.timezone {
            trigger.timezone = Some(timezone.trim().to_owned());
        }
        validate_schedule(
            trigger.schedule.as_deref().unwrap_or_default(),
            trigger.timezone.as_deref().unwrap_or_default(),
        )?;
    }
    let mut rewatch = false;
    if trigger.kind == TriggerKind::Watch
        && let Some(watch) = request.watch
    {
        let watch = validate_watch(db, &trigger.agent_id, watch).await?;
        rewatch = trigger.watch.as_ref() != Some(&watch);
        trigger.watch = Some(watch);
    }
    if let Some(enabled) = request.enabled {
        trigger.enabled = enabled;
    }
    let now = now_millis();
    trigger.updated_at = now;
    trigger.next_run_at = trigger.next_run(now);
    if rewatch && trigger.enabled {
        trigger.next_run_at = Some(now);
    }
    Ok(rewatch)
}

async fn validate_watch(db: &Db, agent_id: &str, watch: Watch) -> ApiResult<Watch> {
    let agent = agents::get(db, agent_id).await?.ok_or(ApiError::NotFound)?;
    watch::validate(db, &agent.space_id, watch).await
}

// --- Repository -------------------------------------------------------------------------------

pub(crate) async fn list_for_agent(db: &Db, agent_id: &str) -> ApiResult<Vec<Trigger>> {
    let rows: Vec<TriggerRow> = sqlx::query_as(
        "SELECT id, agent_id, name, kind, message, schedule, timezone, watch, enabled, next_run_at, \
         last_run_at, last_result, created_at, updated_at FROM triggers \
         WHERE agent_id = $1 ORDER BY created_at",
    )
    .bind(agent_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

pub(crate) async fn get(db: &Db, id: &str) -> ApiResult<Option<Trigger>> {
    let row: Option<TriggerRow> = sqlx::query_as(
        "SELECT id, agent_id, name, kind, message, schedule, timezone, watch, enabled, next_run_at, \
         last_run_at, last_result, created_at, updated_at FROM triggers WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db.pool())
    .await?;
    Ok(row.map(Into::into))
}

/// The trigger if the signed-in person belongs to its agent's space. Other triggers are reported
/// as not found.
pub(crate) async fn get_for(db: &Db, current: &CurrentUser, id: &str) -> ApiResult<Trigger> {
    let trigger = get(db, id).await?.ok_or(ApiError::NotFound)?;
    agents::get_for(db, current, &trigger.agent_id).await?;
    Ok(trigger)
}

async fn get_by_token_hash(db: &Db, token_hash: &str) -> ApiResult<Option<Trigger>> {
    let row: Option<TriggerRow> = sqlx::query_as(
        "SELECT id, agent_id, name, kind, message, schedule, timezone, watch, enabled, next_run_at, \
         last_run_at, last_result, created_at, updated_at FROM triggers \
         WHERE token_hash = $1 AND kind = 'webhook'",
    )
    .bind(token_hash)
    .fetch_optional(db.pool())
    .await?;
    Ok(row.map(Into::into))
}

/// Saves the new `trigger` through `executor`, such as a transaction.
pub(crate) async fn insert<'e>(
    executor: impl Executor<'e, Database = Any>,
    trigger: &Trigger,
    token_hash: Option<&str>,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO triggers (id, agent_id, name, kind, message, schedule, timezone, token_hash, \
         enabled, next_run_at, last_run_at, last_result, created_at, updated_at, watch) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
    )
    .bind(&trigger.id)
    .bind(&trigger.agent_id)
    .bind(&trigger.name)
    .bind(trigger.kind.as_str())
    .bind(&trigger.message)
    .bind(&trigger.schedule)
    .bind(&trigger.timezone)
    .bind(token_hash)
    .bind(i64::from(trigger.enabled))
    .bind(trigger.next_run_at)
    .bind(trigger.last_run_at)
    .bind(&trigger.last_result)
    .bind(trigger.created_at)
    .bind(trigger.updated_at)
    .bind(watch_json(trigger))
    .execute(executor)
    .await?;
    Ok(())
}

/// Saves `trigger` through `executor`, starting its watch over from a fresh baseline when
/// `rewatch`. With `expected`, only if its `updated_at` is still that. Returns whether it was saved.
pub(crate) async fn update<'e>(
    executor: impl Executor<'e, Database = Any>,
    trigger: &Trigger,
    rewatch: bool,
    expected: Option<i64>,
) -> ApiResult<bool> {
    let query = if expected.is_some() {
        sqlx::query(
            "UPDATE triggers SET name = $1, message = $2, schedule = $3, timezone = $4, \
             enabled = $5, next_run_at = $6, updated_at = $7, watch = $8, \
             watch_snapshot = CASE WHEN $9 = 1 THEN NULL ELSE watch_snapshot END \
             WHERE id = $10 AND updated_at = $11",
        )
    } else {
        sqlx::query(
            "UPDATE triggers SET name = $1, message = $2, schedule = $3, timezone = $4, \
             enabled = $5, next_run_at = $6, updated_at = $7, watch = $8, \
             watch_snapshot = CASE WHEN $9 = 1 THEN NULL ELSE watch_snapshot END WHERE id = $10",
        )
    };
    let query = query
        .bind(&trigger.name)
        .bind(&trigger.message)
        .bind(&trigger.schedule)
        .bind(&trigger.timezone)
        .bind(i64::from(trigger.enabled))
        .bind(trigger.next_run_at)
        .bind(trigger.updated_at)
        .bind(watch_json(trigger))
        .bind(i64::from(rewatch))
        .bind(&trigger.id);
    let query = match expected {
        Some(expected) => query.bind(expected),
        None => query,
    };
    Ok(query.execute(executor).await?.rows_affected() == 1)
}

fn watch_json(trigger: &Trigger) -> Option<String> {
    trigger
        .watch
        .as_ref()
        .and_then(|watch| serde_json::to_string(watch).ok())
}

/// What a watch saw last, as a [`watch::fingerprint`].
async fn snapshot(db: &Db, id: &str) -> ApiResult<Option<String>> {
    Ok(
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT watch_snapshot FROM triggers WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(db.pool())
        .await?
        .flatten(),
    )
}

async fn set_snapshot(db: &Db, id: &str, snapshot: Option<&str>) -> ApiResult<()> {
    sqlx::query("UPDATE triggers SET watch_snapshot = $1 WHERE id = $2")
        .bind(snapshot)
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

async fn set_token_hash(db: &Db, id: &str, token_hash: &str) -> ApiResult<()> {
    sqlx::query("UPDATE triggers SET token_hash = $1, updated_at = $2 WHERE id = $3")
        .bind(token_hash)
        .bind(now_millis())
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// Deletes the trigger `id` only if its `updated_at` is still `expected`. Returns whether it did.
pub(crate) async fn delete_if_unchanged<'e>(
    executor: impl Executor<'e, Database = Any>,
    id: &str,
    expected: i64,
) -> ApiResult<bool> {
    Ok(
        sqlx::query("DELETE FROM triggers WHERE id = $1 AND updated_at = $2")
            .bind(id)
            .bind(expected)
            .execute(executor)
            .await?
            .rows_affected()
            == 1,
    )
}

pub(crate) async fn delete(db: &Db, id: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM triggers WHERE id = $1")
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

async fn record_result(db: &Db, id: &str, at: i64, result: &str) -> ApiResult<()> {
    sqlx::query("UPDATE triggers SET last_run_at = $1, last_result = $2 WHERE id = $3")
        .bind(at)
        .bind(result)
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

// --- Delivery ---------------------------------------------------------------------------------

/// What happened to a trigger's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    Delivered,
    /// The agent was busy; the message runs after its current work.
    Queued,
    /// The agent is stopped on purpose; triggers do not start it.
    AgentStopped,
    /// The agent should be running but was not ready in time.
    NotReady,
    Failed(String),
}

impl Delivery {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Delivered => "delivered".into(),
            Self::Queued => "queued".into(),
            Self::AgentStopped => "skipped: the agent is stopped".into(),
            Self::NotReady => "failed: the agent was not running".into(),
            Self::Failed(error) => format!("failed: {error}"),
        }
    }
}

/// Sends `message` to the agent, waiting up to `wait` for it to be ready.
pub async fn deliver(
    db: &Db,
    agents: &Supervisor,
    agent_id: &str,
    message: &str,
    wait: Duration,
) -> Delivery {
    deliver_as(db, agents, agent_id, message, wait, Streaming::FollowUp).await
}

/// [`deliver`] with images (pi's `ImageContent`), for a demonstration the agent should look at.
pub async fn deliver_with_images(
    db: &Db,
    agents: &Supervisor,
    agent_id: &str,
    message: &str,
    images: &[serde_json::Value],
    wait: Duration,
) -> Delivery {
    match agents::get(db, agent_id).await {
        Ok(Some(agent)) if agent.desired_state == DesiredState::Running => {}
        Ok(_) => return Delivery::AgentStopped,
        Err(error) => return Delivery::Failed(error.to_string()),
    }
    let Some(process) = agents.wait_running(agent_id, wait).await else {
        return Delivery::NotReady;
    };
    match process
        .prompt_with_images(message, images, Streaming::FollowUp)
        .await
    {
        Ok(Disposition::Queued) => Delivery::Queued,
        Ok(_) => Delivery::Delivered,
        Err(error) => Delivery::Failed(error.to_string()),
    }
}

/// [`deliver`], queued as `streaming` says while the agent is busy.
pub async fn deliver_as(
    db: &Db,
    agents: &Supervisor,
    agent_id: &str,
    message: &str,
    wait: Duration,
    streaming: Streaming,
) -> Delivery {
    match agents::get(db, agent_id).await {
        Ok(Some(agent)) if agent.desired_state == DesiredState::Running => {}
        Ok(_) => return Delivery::AgentStopped,
        Err(error) => return Delivery::Failed(error.to_string()),
    }
    let Some(process) = agents.wait_running(agent_id, wait).await else {
        return Delivery::NotReady;
    };
    match process.prompt_as(message, streaming).await {
        Ok(Disposition::Queued) => Delivery::Queued,
        Ok(_) => Delivery::Delivered,
        Err(error) => Delivery::Failed(error.to_string()),
    }
}

/// The text an agent receives, with a header saying where it came from.
fn compose(trigger: &Trigger, at: i64, payload: Option<&str>) -> String {
    let mut text = header::write(trigger.kind, &trigger.name, at);
    text.push_str(&trigger.message);
    if let Some(payload) = payload {
        text.push_str(payload);
    }
    text
}

/// Checks a watch and delivers its message when the result changed, or always when `by_hand`.
/// Records and returns the outcome. The first check only records a baseline.
async fn check(agents: &Supervisor, trigger: &Trigger, by_hand: bool, wait: Duration) -> String {
    let db = agents.db();
    let at = now_millis();
    let outcome = check_inner(agents, trigger, by_hand, wait).await;
    let result = match outcome {
        Ok(result) => result,
        Err(error) => format!("failed: {error}"),
    };
    if let Err(error) = record_result(db, &trigger.id, at, &result).await {
        tracing::warn!(trigger = %trigger.id, %error, "could not record trigger result");
    }
    result
}

async fn check_inner(
    agents: &Supervisor,
    trigger: &Trigger,
    by_hand: bool,
    wait: Duration,
) -> ApiResult<String> {
    let db = agents.db();
    let Some(watch) = &trigger.watch else {
        return Err(ApiError::internal("the watch has no settings"));
    };
    // Checks can wake a computer or call a service: not for an agent that is off.
    match agents::get(db, &trigger.agent_id).await? {
        Some(agent) if agent.desired_state == DesiredState::Running => {}
        _ => return Ok(Delivery::AgentStopped.describe()),
    }
    let now = watch::observe(agents, &trigger.agent_id, watch).await?;
    let before = snapshot(db, &trigger.id).await?;
    let fingerprint = watch::fingerprint(&now);
    let changed = before.as_deref() != Some(fingerprint.as_str());
    if changed {
        set_snapshot(db, &trigger.id, Some(&fingerprint)).await?;
    }
    if !by_hand {
        if before.is_none() {
            return Ok("baseline recorded".into());
        }
        if !changed {
            return Ok("no change".into());
        }
    }
    let at = now_millis();
    let payload = watch::describe(watch, before.as_deref(), &now);
    let message = compose(trigger, at, Some(&payload));
    Ok(deliver(db, agents, &trigger.agent_id, &message, wait)
        .await
        .describe())
}

/// Delivers a trigger now and records the outcome.
async fn run(
    db: &Db,
    agents: &Supervisor,
    trigger: &Trigger,
    payload: Option<&str>,
    wait: Duration,
) -> Delivery {
    let at = now_millis();
    let delivery = deliver(
        db,
        agents,
        &trigger.agent_id,
        &compose(trigger, at, payload),
        wait,
    )
    .await;
    if let Err(error) = record_result(db, &trigger.id, at, &delivery.describe()).await {
        tracing::warn!(trigger = %trigger.id, %error, "could not record trigger result");
    }
    delivery
}

// --- Scheduler --------------------------------------------------------------------------------

/// Wakes the scheduler loop when triggers change.
#[derive(Debug, Clone, Default)]
pub struct Scheduler {
    changed: Arc<Notify>,
}

impl Scheduler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Tell the loop to look again, for example after a schedule changed.
    pub fn poke(&self) {
        self.changed.notify_one();
    }

    /// Runs due schedules until the process exits.
    pub fn spawn(&self, db: Db, agents: Supervisor) {
        let changed = Arc::clone(&self.changed);
        tokio::spawn(async move {
            loop {
                let now = now_millis();
                if let Err(error) = fire_due(&db, &agents, now).await {
                    tracing::warn!(%error, "could not run scheduled triggers");
                }
                let wait = match next_due(&db).await {
                    Ok(Some(next)) => {
                        Duration::from_millis(u64::try_from(next - now_millis()).unwrap_or(0))
                    }
                    Ok(None) | Err(_) => MAX_IDLE,
                };
                tokio::select! {
                    () = tokio::time::sleep(wait.min(MAX_IDLE)) => {}
                    () = changed.notified() => {}
                }
            }
        });
    }
}

async fn next_due(db: &Db) -> ApiResult<Option<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT MIN(next_run_at) FROM triggers WHERE kind IN ('schedule', 'watch') AND enabled = 1",
    )
    .fetch_one(db.pool())
    .await?)
}

/// Starts every schedule and watch due at `now`. Returns how many fired.
///
/// Each moves to its next run. A run missed while the server was down fires once, then the
/// schedule continues from now.
///
/// # Errors
///
/// When the database fails.
pub async fn fire_due(db: &Db, agents: &Supervisor, now: i64) -> ApiResult<usize> {
    let rows: Vec<TriggerRow> = sqlx::query_as(
        "SELECT id, agent_id, name, kind, message, schedule, timezone, watch, enabled, next_run_at, \
         last_run_at, last_result, created_at, updated_at FROM triggers \
         WHERE kind IN ('schedule', 'watch') AND enabled = 1 AND next_run_at <= $1 \
         ORDER BY next_run_at LIMIT $2",
    )
    .bind(now)
    .bind(DUE_BATCH)
    .fetch_all(db.pool())
    .await?;
    let mut fired = 0;
    for trigger in rows.into_iter().map(Trigger::from) {
        // Claim the run: only the update that still sees the old time fires it.
        let claimed =
            sqlx::query("UPDATE triggers SET next_run_at = $1 WHERE id = $2 AND next_run_at = $3")
                .bind(trigger.next_run(now))
                .bind(&trigger.id)
                .bind(trigger.next_run_at)
                .execute(db.pool())
                .await?
                .rows_affected()
                == 1;
        if !claimed {
            continue;
        }
        fired += 1;
        let (db, agents) = (db.clone(), agents.clone());
        tokio::spawn(async move {
            let result = if trigger.kind == TriggerKind::Watch {
                check(&agents, &trigger, false, SCHEDULE_WAIT).await
            } else {
                run(&db, &agents, &trigger, None, SCHEDULE_WAIT)
                    .await
                    .describe()
            };
            tracing::info!(trigger = %trigger.id, agent = %trigger.agent_id, %result, "scheduled trigger");
        });
    }
    Ok(fired)
}
