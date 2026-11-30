//! Changes an agent asks to make that wait for a person.
//!
//! An agent's tool proposes a change ([`propose`]) and returns at once: nothing is applied. An owner
//! of the agent's space approves or rejects it (see `routes`); approving applies it through the code
//! of its [`ApprovalKind`]. Either way the agent is told the decision as a message. A request stays
//! pending until someone decides, the agent withdraws it, or a newer request of the agent about the
//! same subject replaces it. Nothing expires.
//!
//! Each kind supplies what the person sees (a summary and [`ApprovalField`] rows with the values
//! before and after) and a JSON payload that only its own code reads back when applying.

mod routes;

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Any, Executor};
use utoipa::ToSchema;

pub use routes::router;

use crate::agents::{AgentRecord, Supervisor};
use crate::auth::User;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;
use crate::triggers::Delivery;

/// How long telling the agent a decision waits for it to be ready.
const NOTIFY_WAIT: Duration = Duration::from_secs(60);
/// The longest reason a person may give for a rejection, in characters.
pub const MAX_REASON: usize = 2000;
/// How many decided requests an agent's `list_approvals` shows besides the pending ones.
const RECENT_DECIDED: i64 = 20;

/// What a request changes. Each kind applies its own payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    /// A schedule, watch or webhook of the agent (`triggers::approval`).
    Trigger,
}

impl ApprovalKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Trigger => "trigger",
        }
    }

    fn parse(value: &str) -> ApiResult<Self> {
        match value {
            "trigger" => Ok(Self::Trigger),
            other => Err(ApiError::internal(format!("unknown approval kind {other}"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalAction {
    Create,
    Update,
    Delete,
}

impl ApprovalAction {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "update" => Self::Update,
            "delete" => Self::Delete,
            _ => Self::Create,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    /// Waiting for an owner. Nothing is applied.
    Pending,
    /// An owner approved it and it was applied.
    Approved,
    /// An owner rejected it. Nothing was applied.
    Rejected,
    /// The agent took it back.
    Withdrawn,
    /// A newer request of the agent about the same thing took its place.
    Replaced,
    /// An owner approved it but it could not be applied, as `reason` says. Nothing was applied.
    Failed,
}

impl ApprovalStatus {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Withdrawn => "withdrawn",
            Self::Replaced => "replaced",
            Self::Failed => "failed",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "approved" => Self::Approved,
            "rejected" => Self::Rejected,
            "withdrawn" => Self::Withdrawn,
            "replaced" => Self::Replaced,
            "failed" => Self::Failed,
            _ => Self::Pending,
        }
    }
}

/// One row of what a request changes. `before` is unset for what it adds, `after` for what it
/// removes; a row whose two values differ is a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApprovalField {
    pub label: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// A change an agent asked to make, and what became of it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Approval {
    pub id: String,
    pub space_id: String,
    pub agent_id: String,
    pub kind: ApprovalKind,
    pub action: ApprovalAction,
    /// What the agent asks to do, as in `create the schedule “Digest”`.
    pub summary: String,
    /// Anything else to know before deciding.
    pub note: Option<String>,
    /// The definition, before and after: the whole of what is added, the whole of what is
    /// removed, or both sides of a change.
    pub fields: Vec<ApprovalField>,
    pub status: ApprovalStatus,
    /// Why it was rejected (when the person said) or why it failed.
    pub reason: Option<String>,
    /// The person who decided.
    pub decided_by: Option<String>,
    pub decided_at: Option<i64>,
    pub created_at: i64,
}

#[derive(sqlx::FromRow)]
struct ApprovalRow {
    id: String,
    space_id: String,
    agent_id: String,
    kind: String,
    action: String,
    summary: String,
    note: Option<String>,
    fields: String,
    status: String,
    reason: Option<String>,
    decided_by: Option<String>,
    decided_at: Option<i64>,
    created_at: i64,
}

impl TryFrom<ApprovalRow> for Approval {
    type Error = ApiError;

    fn try_from(row: ApprovalRow) -> ApiResult<Self> {
        Ok(Self {
            id: row.id,
            space_id: row.space_id,
            agent_id: row.agent_id,
            kind: ApprovalKind::parse(&row.kind)?,
            action: ApprovalAction::parse(&row.action),
            summary: row.summary,
            note: row.note,
            fields: serde_json::from_str(&row.fields).map_err(ApiError::internal)?,
            status: ApprovalStatus::parse(&row.status),
            reason: row.reason,
            decided_by: row.decided_by,
            decided_at: row.decided_at,
            created_at: row.created_at,
        })
    }
}

/// The `approvals` columns [`ApprovalRow`] reads, as a literal for `concat!`.
macro_rules! columns {
    () => {
        "id, space_id, agent_id, kind, action, summary, note, fields, status, reason, decided_by, \
         decided_at, created_at"
    };
}

/// What an agent's tool asks a person to approve.
#[derive(Debug, Clone)]
pub struct Proposal {
    pub kind: ApprovalKind,
    pub action: ApprovalAction,
    /// What it is about, such as a trigger id. A pending request of the same agent with the same
    /// subject is replaced.
    pub subject: Option<String>,
    pub summary: String,
    pub note: Option<String>,
    pub fields: Vec<ApprovalField>,
    /// What the kind's code applies on approval.
    pub payload: Value,
}

/// Saves `proposal` as a pending request of `agent`, in place of its pending requests about the
/// same subject. Returns the request and the ids of those it replaced.
///
/// # Errors
///
/// When the database fails.
pub async fn propose(
    db: &Db,
    agent: &AgentRecord,
    proposal: Proposal,
) -> ApiResult<(Approval, Vec<String>)> {
    let now = now_millis();
    let approval = Approval {
        id: uuid::Uuid::now_v7().to_string(),
        space_id: agent.space_id.clone(),
        agent_id: agent.id.clone(),
        kind: proposal.kind,
        action: proposal.action,
        summary: proposal.summary,
        note: proposal.note,
        fields: proposal.fields,
        status: ApprovalStatus::Pending,
        reason: None,
        decided_by: None,
        decided_at: None,
        created_at: now,
    };
    let fields = serde_json::to_string(&approval.fields).map_err(ApiError::internal)?;
    let payload = serde_json::to_string(&proposal.payload).map_err(ApiError::internal)?;
    let mut tx = db.pool().begin().await?;
    // Writes first: a transaction that read before writing would fail, rather than wait, when
    // another connection wrote in between (SQLite in WAL mode). Touching the agent's row first
    // also makes its concurrent proposals take turns on Postgres, where the replacement below
    // would otherwise miss a request another transaction is inserting.
    sqlx::query("UPDATE agents SET updated_at = updated_at WHERE id = $1")
        .bind(&agent.id)
        .execute(&mut *tx)
        .await?;
    let replaced: Vec<String> = match &proposal.subject {
        Some(subject) => {
            sqlx::query_scalar(
                "UPDATE approvals SET status = 'replaced', decided_at = $1 \
                 WHERE agent_id = $2 AND subject = $3 AND status = 'pending' RETURNING id",
            )
            .bind(now)
            .bind(&agent.id)
            .bind(subject)
            .fetch_all(&mut *tx)
            .await?
        }
        None => Vec::new(),
    };
    sqlx::query(
        "INSERT INTO approvals (id, space_id, agent_id, kind, action, subject, summary, note, \
         fields, payload, status, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'pending', $11)",
    )
    .bind(&approval.id)
    .bind(&approval.space_id)
    .bind(&approval.agent_id)
    .bind(approval.kind.as_str())
    .bind(approval.action.as_str())
    .bind(&proposal.subject)
    .bind(&approval.summary)
    .bind(&approval.note)
    .bind(fields)
    .bind(payload)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((approval, replaced))
}

/// The pending requests of a space, oldest first.
pub(crate) async fn list_pending(db: &Db, space_id: &str) -> ApiResult<Vec<Approval>> {
    let rows: Vec<ApprovalRow> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM approvals WHERE space_id = $1 AND status = 'pending' ORDER BY created_at, id"
    ))
    .bind(space_id)
    .fetch_all(db.pool())
    .await?;
    rows.into_iter().map(Approval::try_from).collect()
}

/// An agent's pending requests and its latest decided ones, newest first.
pub(crate) async fn list_for_agent(db: &Db, agent_id: &str) -> ApiResult<Vec<Approval>> {
    let mut rows: Vec<ApprovalRow> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM approvals WHERE agent_id = $1 AND status = 'pending' \
         ORDER BY created_at DESC, id DESC"
    ))
    .bind(agent_id)
    .fetch_all(db.pool())
    .await?;
    let decided: Vec<ApprovalRow> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM approvals WHERE agent_id = $1 AND status <> 'pending' \
         ORDER BY created_at DESC, id DESC LIMIT $2"
    ))
    .bind(agent_id)
    .bind(RECENT_DECIDED)
    .fetch_all(db.pool())
    .await?;
    rows.extend(decided);
    rows.into_iter().map(Approval::try_from).collect()
}

/// A request and its payload.
pub(crate) async fn get(db: &Db, id: &str) -> ApiResult<Option<(Approval, Value)>> {
    #[derive(sqlx::FromRow)]
    struct WithPayload {
        #[sqlx(flatten)]
        row: ApprovalRow,
        payload: String,
    }
    let found: Option<WithPayload> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        ", payload FROM approvals WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db.pool())
    .await?;
    let Some(found) = found else {
        return Ok(None);
    };
    let payload = serde_json::from_str(&found.payload).map_err(ApiError::internal)?;
    Ok(Some((Approval::try_from(found.row)?, payload)))
}

/// Moves a pending request to `status`, with the message that tells the agent, if any. False when
/// it was no longer pending: someone else decided first, or the agent withdrew or replaced it.
async fn settle<'e>(
    executor: impl Executor<'e, Database = Any>,
    approval: &mut Approval,
    (status, reason, by): (ApprovalStatus, Option<String>, Option<&User>),
    notice: Option<&str>,
) -> ApiResult<bool> {
    let now = now_millis();
    let notice =
        notice.map(|text| format!("[approval {} {}]\n{text}", approval.id, status.as_str()));
    let settled = sqlx::query(
        "UPDATE approvals SET status = $1, reason = $2, decided_by = $3, decided_at = $4, \
         notice = $5, notified_at = NULL, notifying_at = NULL, queued_at = NULL \
         WHERE id = $6 AND status = 'pending'",
    )
    .bind(status.as_str())
    .bind(&reason)
    .bind(by.map(|user| user.id.as_str()))
    .bind(now)
    .bind(notice)
    .bind(&approval.id)
    .execute(executor)
    .await?
    .rows_affected()
        == 1;
    if settled {
        approval.status = status;
        approval.reason = reason;
        approval.decided_by = by.map(|user| user.id.clone());
        approval.decided_at = Some(now);
    }
    Ok(settled)
}

/// Sets the message that tells the agent of a decision made through `executor`.
async fn set_notice<'e>(
    executor: impl Executor<'e, Database = Any>,
    approval: &Approval,
    text: &str,
) -> ApiResult<()> {
    sqlx::query("UPDATE approvals SET notice = $1 WHERE id = $2")
        .bind(format!(
            "[approval {} {}]\n{text}",
            approval.id,
            approval.status.as_str()
        ))
        .bind(&approval.id)
        .execute(executor)
        .await?;
    Ok(())
}

/// Takes back a pending request of the agent's own.
///
/// # Errors
///
/// [`ApiError::BadRequest`] when the agent has no such pending request.
pub async fn withdraw(db: &Db, agent_id: &str, id: &str) -> ApiResult<Approval> {
    let not_pending = || {
        ApiError::BadRequest(
            "approval_not_pending",
            format!("You have no pending request `{id}`. Call list_approvals to see yours."),
        )
    };
    let (mut approval, _) = get(db, id.trim())
        .await?
        .filter(|(approval, _)| approval.agent_id == agent_id)
        .ok_or_else(not_pending)?;
    let withdrawn = (ApprovalStatus::Withdrawn, None, None);
    if !settle(db.pool(), &mut approval, withdrawn, None).await? {
        return Err(not_pending());
    }
    Ok(approval)
}

/// What applying a request did.
#[derive(Debug, Default)]
pub struct Applied {
    /// For the agent: what it now has, such as `It is saved as trigger …`.
    pub outcome: String,
    /// A new webhook's secret token, for the person who approved only.
    pub webhook_token: Option<String>,
}

/// The result of approving a request.
#[derive(Debug)]
pub struct Approved {
    pub approval: Approval,
    pub webhook_token: Option<String>,
}

/// Approves a pending request for `by`, who must own its space, and applies it. A request that
/// cannot be applied any more ends as [`ApprovalStatus::Failed`] with the reason, and nothing
/// changes. The agent is told either way.
///
/// # Errors
///
/// [`ApiError::Conflict`] when it is no longer pending.
pub(crate) async fn approve(
    agents: &Supervisor,
    mut approval: Approval,
    payload: Value,
    by: &User,
) -> ApiResult<Approved> {
    let db = agents.db();
    // Checks first, reading freely. Then the decision, the change and the message to the agent
    // are saved together, in a transaction that only writes: claiming the request is its first
    // write, so SQLite makes it wait for other writers rather than fail, and it never waits on
    // another connection while it holds the write lock.
    let planned = match approval.kind {
        ApprovalKind::Trigger => {
            crate::triggers::approval::plan(agents, &approval.agent_id, payload).await
        }
    };
    let applied = match planned {
        Ok(planned) => {
            let mut tx = db.pool().begin().await?;
            let approved = (ApprovalStatus::Approved, None, Some(by));
            if !settle(&mut *tx, &mut approval, approved, None).await? {
                return Err(not_pending());
            }
            match crate::triggers::approval::write(&mut tx, planned).await {
                Ok(applied) => Ok((tx, applied)),
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    };
    match applied {
        Ok((mut tx, applied)) => {
            let text = format!(
                "{} approved your request to {}. {}",
                by.name, approval.summary, applied.outcome
            );
            set_notice(&mut *tx, &approval, &text).await?;
            tx.commit().await?;
            match approval.kind {
                ApprovalKind::Trigger => agents.scheduler().poke(),
            }
            deliver_later(agents, &approval.agent_id);
            Ok(Approved {
                approval,
                webhook_token: applied.webhook_token,
            })
        }
        Err(error) => {
            // Nothing of it is kept (a transaction left open rolls back); the request ends as
            // failed instead, with why.
            let reason = match error {
                ApiError::Internal(error) => {
                    tracing::warn!(approval = %approval.id, %error, "could not apply an approval");
                    "Tuttofare failed to apply it.".to_owned()
                }
                ApiError::NotFound => "It no longer exists.".to_owned(),
                ApiError::BadRequest(_, detail)
                | ApiError::Conflict(_, detail)
                | ApiError::Unavailable(_, detail)
                | ApiError::Refused(_, detail) => detail,
                other => other.to_string(),
            };
            let text = format!(
                "{} approved your request to {}, but it could not be applied: {reason} Nothing \
                 changed. Ask again if it is still needed.",
                by.name, approval.summary
            );
            approval.status = ApprovalStatus::Pending;
            let failed = (ApprovalStatus::Failed, Some(reason), Some(by));
            if !settle(db.pool(), &mut approval, failed, Some(&text)).await? {
                return Err(not_pending());
            }
            deliver_later(agents, &approval.agent_id);
            Ok(Approved {
                approval,
                webhook_token: None,
            })
        }
    }
}

/// Rejects a pending request for `by`, who must own its space, with their optional reason.
///
/// # Errors
///
/// [`ApiError::Conflict`] when it is no longer pending, [`ApiError::BadRequest`] when the reason is
/// too long.
pub(crate) async fn reject(
    agents: &Supervisor,
    mut approval: Approval,
    reason: Option<String>,
    by: &User,
) -> ApiResult<Approval> {
    let reason = reason
        .map(|reason| reason.trim().to_owned())
        .filter(|reason| !reason.is_empty());
    if reason
        .as_ref()
        .is_some_and(|reason| reason.chars().count() > MAX_REASON)
    {
        return Err(ApiError::BadRequest(
            "invalid_reason",
            format!("Keep the reason under {MAX_REASON} characters."),
        ));
    }
    let because = reason
        .as_ref()
        .map_or_else(String::new, |reason| format!(" Their reason: “{reason}”"));
    let text = format!(
        "{} rejected your request to {}.{because} Nothing changed. Do not make this change unless \
         you ask again and they approve it.",
        by.name, approval.summary
    );
    let rejected = (ApprovalStatus::Rejected, reason, Some(by));
    if !settle(agents.db().pool(), &mut approval, rejected, Some(&text)).await? {
        return Err(not_pending());
    }
    deliver_later(agents, &approval.agent_id);
    Ok(approval)
}

fn not_pending() -> ApiError {
    ApiError::Conflict(
        "approval_not_pending",
        "This request was already decided, withdrawn or replaced.".into(),
    )
}

/// Delivers the agent's decisions it has not heard yet in the background, so the person's answer
/// never waits for the agent.
fn deliver_later(agents: &Supervisor, agent_id: &str) {
    let (agents, agent_id) = (agents.clone(), agent_id.to_owned());
    tokio::spawn(async move { deliver_notices(&agents, &agent_id).await });
}

/// Releases the claims of deliveries a previous run of the server left unfinished, so they are
/// delivered again. Only one server runs per database, so none is in progress at its start.
///
/// # Errors
///
/// When the database fails.
pub async fn release_claims(db: &Db) -> ApiResult<()> {
    sqlx::query("UPDATE approvals SET notifying_at = NULL WHERE notifying_at IS NOT NULL")
        .execute(db.pool())
        .await?;
    Ok(())
}

/// Claims the notice of request `id` for one delivery. False when it needs none: another took it,
/// or it was delivered or queued meanwhile.
///
/// # Errors
///
/// When the database fails.
pub async fn claim_notice(db: &Db, id: &str) -> ApiResult<bool> {
    Ok(sqlx::query(
        "UPDATE approvals SET notifying_at = $1 WHERE id = $2 AND notice IS NOT NULL \
         AND notified_at IS NULL AND notifying_at IS NULL AND queued_at IS NULL",
    )
    .bind(now_millis())
    .bind(id)
    .execute(db.pool())
    .await?
    .rows_affected()
        == 1)
}

/// Records what became of a delivery and releases its claim.
///
/// A notice the agent read already (pi can take a queued one in before this runs, see
/// [`confirm_read`]) stays delivered. Retried a few times: a claim left behind would hold the
/// notice back until the server restarts.
///
/// # Errors
///
/// When the database keeps failing.
pub async fn record_delivery(
    db: &Db,
    id: &str,
    notified_at: Option<i64>,
    queued_at: Option<i64>,
) -> ApiResult<()> {
    let mut attempt = 0;
    loop {
        let recorded = sqlx::query(
            "UPDATE approvals SET notified_at = COALESCE(notified_at, $1), \
             queued_at = CASE WHEN notified_at IS NULL THEN $2 ELSE NULL END, \
             notifying_at = NULL WHERE id = $3",
        )
        .bind(notified_at)
        .bind(queued_at)
        .bind(id)
        .execute(db.pool())
        .await;
        match recorded {
            Ok(_) => return Ok(()),
            Err(error) if attempt >= 4 => return Err(error.into()),
            Err(error) => {
                tracing::debug!(approval = %id, %error, "could not record a delivery, retrying");
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(250 << attempt)).await;
            }
        }
    }
}

/// Settles the notices queued before `up_at`, in the agent's previous process, against the
/// `history` the fresh one (up since `up_at`) resumed.
///
/// Those it has count as delivered; the others are sent again, since a crash or a restart dropped
/// them. Without a history nothing changes.
///
/// # Errors
///
/// When the database fails.
pub async fn confirm_queued(
    db: &Db,
    agent_id: &str,
    up_at: i64,
    history: Option<&[Value]>,
) -> ApiResult<()> {
    let Some(history) = history else {
        return Ok(());
    };
    settle_queued(db, agent_id, up_at, history).await
}

/// Marks the agent's queued notices that `history`, its conversation when a run settled, has as
/// delivered.
///
/// Done at each settle, before compaction can drop them from later histories. The others stay
/// queued: they may still be waiting in the queue.
///
/// # Errors
///
/// When the database fails.
pub async fn confirm_read(db: &Db, agent_id: &str, history: &[Value]) -> ApiResult<()> {
    // Those being delivered count too: pi may take one in before its delivery is recorded.
    let sent: Vec<(String,)> = sqlx::query_as(
        "SELECT id FROM approvals WHERE agent_id = $1 AND notified_at IS NULL \
         AND (queued_at IS NOT NULL OR notifying_at IS NOT NULL)",
    )
    .bind(agent_id)
    .fetch_all(db.pool())
    .await?;
    for (id,) in sent {
        if mentions(history, &id) {
            sqlx::query(
                "UPDATE approvals SET notified_at = $1, queued_at = NULL \
                 WHERE id = $2 AND notified_at IS NULL",
            )
            .bind(now_millis())
            .bind(&id)
            .execute(db.pool())
            .await?;
        }
    }
    Ok(())
}

/// Whether `history` has the notice of request `id`.
fn mentions(history: &[Value], id: &str) -> bool {
    let header = format!("[approval {id} ");
    history
        .iter()
        .any(|message| message.to_string().contains(&header))
}

/// Settles the notices queued before `before` against `history`: those it has as delivered, the
/// others for sending again.
async fn settle_queued(db: &Db, agent_id: &str, before: i64, history: &[Value]) -> ApiResult<()> {
    let queued: Vec<(String,)> = sqlx::query_as(
        "SELECT id FROM approvals WHERE agent_id = $1 AND queued_at < $2 \
         AND notified_at IS NULL",
    )
    .bind(agent_id)
    .bind(before)
    .fetch_all(db.pool())
    .await?;
    for (id,) in queued {
        let read = mentions(history, &id);
        sqlx::query(
            "UPDATE approvals SET notified_at = $1, queued_at = NULL WHERE id = $2 \
             AND queued_at < $3",
        )
        .bind(read.then(now_millis))
        .bind(&id)
        .bind(before)
        .execute(db.pool())
        .await?;
    }
    Ok(())
}

/// Delivers the decisions the agent has not been told yet, oldest first.
///
/// Each is claimed before it is sent, so it goes out once however many of these run; one that
/// cannot be delivered (the agent is stopped or not ready) is released for the agent's next start
/// and ends the round.
pub async fn deliver_notices(agents: &Supervisor, agent_id: &str) {
    if let Err(error) = try_deliver_notices(agents, agent_id).await {
        tracing::warn!(agent = %agent_id, %error, "could not deliver approval decisions");
    }
}

async fn try_deliver_notices(agents: &Supervisor, agent_id: &str) -> ApiResult<()> {
    let db = agents.db();
    let waiting: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, notice FROM approvals \
         WHERE agent_id = $1 AND notice IS NOT NULL AND notified_at IS NULL \
         AND notifying_at IS NULL AND queued_at IS NULL ORDER BY decided_at, id",
    )
    .bind(agent_id)
    .fetch_all(db.pool())
    .await?;
    for (id, notice) in waiting {
        if !claim_notice(db, &id).await? {
            continue;
        }
        let delivery = crate::triggers::deliver(db, agents, agent_id, &notice, NOTIFY_WAIT).await;
        tracing::info!(agent = %agent_id, approval = %id, result = %delivery.describe(), "approval decision");
        // A queued notice lives only in the process's memory until the agent reads it, so it is
        // confirmed against the conversation when a process next starts ([`confirm_queued`]).
        let now = now_millis();
        let (notified_at, queued_at) = match delivery {
            Delivery::Delivered => (Some(now), None),
            Delivery::Queued => (None, Some(now)),
            _ => (None, None),
        };
        record_delivery(db, &id, notified_at, queued_at).await?;
        if notified_at.is_none() && queued_at.is_none() {
            break;
        }
    }
    Ok(())
}
