//! An agent's changes to its own schedules, watches and webhooks.
//!
//! Its tools propose them through [`crate::approvals`], and nothing is saved until an owner of its
//! space approves. Changes people make themselves (`routes`) need no approval.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::AnyConnection;

use super::{CreateTriggerRequest, Trigger, TriggerKind, UpdateTriggerRequest, WatchSource};
use crate::agents::{AgentRecord, Supervisor};
use crate::approvals::{self, Applied, ApprovalAction, ApprovalField, ApprovalKind, Proposal};
use crate::db::Db;
use crate::error::{ApiError, ApiResult};

/// What an approval applies. A change or deletion only applies to the trigger as it was when the
/// agent asked (`updated_at`): the person approved what they saw.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Change {
    Create {
        request: CreateTriggerRequest,
    },
    Update {
        id: String,
        updated_at: i64,
        request: UpdateTriggerRequest,
    },
    Delete {
        id: String,
        updated_at: i64,
    },
}

const fn noun(kind: TriggerKind) -> &'static str {
    match kind {
        TriggerKind::Schedule => "schedule",
        TriggerKind::Webhook => "webhook",
        TriggerKind::Watch => "watch",
    }
}

/// Asks to add the trigger `request` describes to `agent`. It is checked now, so the person is
/// only asked about one that can be saved.
///
/// # Errors
///
/// When the trigger is invalid.
pub(crate) async fn propose_create(
    agents: &Supervisor,
    agent: &AgentRecord,
    request: CreateTriggerRequest,
) -> ApiResult<Value> {
    let db = agents.db();
    if let Some(watch) = &request.watch {
        super::watch::check_computer(agents.computers(), &agent.id, watch).await?;
    }
    let preview = super::prepare(db, &agent.id, request.clone()).await?;
    let note = (preview.kind == TriggerKind::Webhook).then(|| {
        "Approving makes a secret URL: anyone who has it can message the agent. It is shown to you \
         once; the agent never gets it."
            .to_owned()
    });
    let proposal = Proposal {
        kind: ApprovalKind::Trigger,
        action: ApprovalAction::Create,
        // Asking again for a trigger of the same name revises the request.
        subject: Some(format!("new:{}", preview.name.to_lowercase())),
        summary: format!("create the {} “{}”", noun(preview.kind), preview.name),
        note,
        fields: fields(db, None, Some(&preview)).await?,
        payload: payload(&Change::Create { request })?,
    };
    pending(db, agent, proposal).await
}

/// Asks to change `trigger`, one of `agent`'s own.
///
/// # Errors
///
/// When the change is invalid or changes nothing.
pub(crate) async fn propose_update(
    agents: &Supervisor,
    agent: &AgentRecord,
    trigger: Trigger,
    request: UpdateTriggerRequest,
) -> ApiResult<Value> {
    let db = agents.db();
    if trigger.kind == TriggerKind::Watch
        && let Some(watch) = &request.watch
    {
        super::watch::check_computer(agents.computers(), &agent.id, watch).await?;
    }
    let mut after = trigger.clone();
    super::revise(db, &mut after, request.clone()).await?;
    let fields = fields(db, Some(&trigger), Some(&after)).await?;
    let changed: Vec<&ApprovalField> = fields
        .iter()
        .filter(|field| field.before != field.after)
        .collect();
    let noun = noun(trigger.kind);
    let verb = match changed.as_slice() {
        [] => {
            return Err(ApiError::BadRequest(
                "nothing_to_change",
                format!("That changes nothing: the {noun} is like that already."),
            ));
        }
        [only] if only.label == STATE => {
            if after.enabled {
                "turn on"
            } else {
                "pause"
            }
        }
        _ => "change",
    };
    let proposal = Proposal {
        kind: ApprovalKind::Trigger,
        action: ApprovalAction::Update,
        subject: Some(trigger.id.clone()),
        summary: format!("{verb} the {noun} “{}”", trigger.name),
        note: None,
        fields,
        payload: payload(&Change::Update {
            id: trigger.id.clone(),
            updated_at: trigger.updated_at,
            request,
        })?,
    };
    pending(db, agent, proposal).await
}

/// Asks to delete `trigger`, one of `agent`'s own.
///
/// # Errors
///
/// When the database fails.
pub(crate) async fn propose_delete(
    agents: &Supervisor,
    agent: &AgentRecord,
    trigger: Trigger,
) -> ApiResult<Value> {
    let db = agents.db();
    let note = (trigger.kind == TriggerKind::Webhook)
        .then(|| "Its URL stops working, wherever it is used.".to_owned());
    let proposal = Proposal {
        kind: ApprovalKind::Trigger,
        action: ApprovalAction::Delete,
        subject: Some(trigger.id.clone()),
        summary: format!("delete the {} “{}”", noun(trigger.kind), trigger.name),
        note,
        fields: fields(db, Some(&trigger), None).await?,
        payload: payload(&Change::Delete {
            id: trigger.id.clone(),
            updated_at: trigger.updated_at,
        })?,
    };
    pending(db, agent, proposal).await
}

fn payload(change: &Change) -> ApiResult<Value> {
    serde_json::to_value(change).map_err(ApiError::internal)
}

/// Saves the proposal and tells the agent it waits.
async fn pending(db: &Db, agent: &AgentRecord, proposal: Proposal) -> ApiResult<Value> {
    let (approval, replaced) = approvals::propose(db, agent, proposal).await?;
    let mut result = json!({
        "status": "pending_approval",
        "approval_id": approval.id,
        "note": "Nothing is saved yet. An owner of your space approves or rejects this, and you \
                 get a message with the decision; until then do not act as if it were saved. \
                 Asking again about the same trigger replaces this request; withdraw_approval \
                 takes it back.",
    });
    if !replaced.is_empty()
        && let Some(result) = result.as_object_mut()
    {
        result.insert("replaced".into(), json!(replaced));
    }
    Ok(result)
}

/// An approved change, checked and ready to write.
#[derive(Debug)]
pub(crate) enum Planned {
    Create {
        trigger: Box<Trigger>,
        token: Option<String>,
    },
    Update {
        trigger: Box<Trigger>,
        rewatch: bool,
        updated_at: i64,
    },
    Delete {
        id: String,
        updated_at: i64,
    },
}

/// Checks an approved change for `agent_id` and works out what to write. Reads only, outside the
/// approval's transaction, so that transaction never waits on another connection.
///
/// # Errors
///
/// When the trigger changed or went away since the agent asked, or the change no longer fits.
pub(crate) async fn plan(
    agents: &Supervisor,
    agent_id: &str,
    payload: Value,
) -> ApiResult<Planned> {
    let db = agents.db();
    let change: Change = serde_json::from_value(payload).map_err(ApiError::internal)?;
    Ok(match change {
        Change::Create { request } => {
            if let Some(watch) = &request.watch {
                super::watch::check_computer(agents.computers(), agent_id, watch).await?;
            }
            let trigger = super::prepare(db, agent_id, request).await?;
            let token = (trigger.kind == TriggerKind::Webhook).then(crate::auth::new_token);
            Planned::Create {
                trigger: Box::new(trigger),
                token,
            }
        }
        Change::Update {
            id,
            updated_at,
            request,
        } => {
            let mut trigger = as_asked(db, agent_id, &id, updated_at).await?;
            if trigger.kind == TriggerKind::Watch
                && let Some(watch) = &request.watch
            {
                super::watch::check_computer(agents.computers(), agent_id, watch).await?;
            }
            let rewatch = super::revise(db, &mut trigger, request).await?;
            Planned::Update {
                trigger: Box::new(trigger),
                rewatch,
                updated_at,
            }
        }
        Change::Delete { id, updated_at } => {
            as_asked(db, agent_id, &id, updated_at).await?;
            Planned::Delete { id, updated_at }
        }
    })
}

/// Writes a planned change through `tx`, the approval's own transaction, so the change and the
/// decision are saved together. The caller pokes the scheduler once it commits.
///
/// # Errors
///
/// When the trigger changed since it was planned, or the database fails.
pub(crate) async fn write(tx: &mut AnyConnection, planned: Planned) -> ApiResult<Applied> {
    match planned {
        Planned::Create { trigger, token } => {
            let hash = token.as_deref().map(crate::auth::hash_token);
            super::insert(&mut *tx, &trigger, hash.as_deref()).await?;
            let mut outcome = format!("It is saved as trigger {}.", trigger.id);
            if token.is_some() {
                outcome.push_str(" Its URL was shown to the person once; you do not get it.");
            }
            Ok(Applied {
                outcome,
                webhook_token: token,
            })
        }
        Planned::Update {
            trigger,
            rewatch,
            updated_at,
        } => {
            if !super::update(&mut *tx, &trigger, rewatch, Some(updated_at)).await? {
                return Err(changed_since());
            }
            Ok(Applied {
                outcome: "It is saved.".into(),
                webhook_token: None,
            })
        }
        Planned::Delete { id, updated_at } => {
            if !super::delete_if_unchanged(&mut *tx, &id, updated_at).await? {
                return Err(changed_since());
            }
            Ok(Applied {
                outcome: "It is deleted.".into(),
                webhook_token: None,
            })
        }
    }
}

/// The agent's trigger `id`, if it is still as it was when the agent asked.
async fn as_asked(db: &Db, agent_id: &str, id: &str, updated_at: i64) -> ApiResult<Trigger> {
    let trigger = super::get(db, id)
        .await?
        .filter(|trigger| trigger.agent_id == agent_id)
        .ok_or_else(|| {
            ApiError::BadRequest("trigger_gone", "The trigger no longer exists.".into())
        })?;
    if trigger.updated_at != updated_at {
        return Err(changed_since());
    }
    Ok(trigger)
}

fn changed_since() -> ApiError {
    ApiError::Conflict(
        "trigger_changed",
        "The trigger was changed after the agent asked.".into(),
    )
}

const STATE: &str = "State";
/// The rows of [`fields`], in order.
const LABELS: [&str; 10] = [
    "Kind",
    "Name",
    "Schedule",
    "Watches",
    "Connector",
    "Arguments",
    "Checks every",
    "Compares",
    "Message",
    STATE,
];

/// The rows the person sees: each value of `before` and `after` that either has.
async fn fields(
    db: &Db,
    before: Option<&Trigger>,
    after: Option<&Trigger>,
) -> ApiResult<Vec<ApprovalField>> {
    let before = match before {
        Some(trigger) => rows(db, trigger).await?,
        None => Vec::new(),
    };
    let after = match after {
        Some(trigger) => rows(db, trigger).await?,
        None => Vec::new(),
    };
    let find = |rows: &[(&str, String)], label: &str| {
        rows.iter()
            .find(|(name, _)| *name == label)
            .map(|(_, value)| value.clone())
    };
    Ok(LABELS
        .iter()
        .filter_map(|&label| {
            let field = ApprovalField {
                label: label.to_owned(),
                before: find(&before, label),
                after: find(&after, label),
            };
            (field.before.is_some() || field.after.is_some()).then_some(field)
        })
        .collect())
}

/// A trigger's definition as labelled values, labels from [`LABELS`].
async fn rows(db: &Db, trigger: &Trigger) -> ApiResult<Vec<(&'static str, String)>> {
    let kind = match trigger.kind {
        TriggerKind::Schedule => "Schedule",
        TriggerKind::Webhook => "Webhook",
        TriggerKind::Watch => "Watch",
    };
    let mut rows = vec![("Kind", kind.to_owned()), ("Name", trigger.name.clone())];
    if let (Some(schedule), Some(timezone)) = (&trigger.schedule, &trigger.timezone) {
        rows.push(("Schedule", format!("{schedule} ({timezone})")));
    }
    if let Some(watch) = &trigger.watch {
        let source = match watch.source {
            WatchSource::Files => "Files",
            WatchSource::Url => "URL",
            WatchSource::Command => "Command",
            WatchSource::Tool => "Tool",
        };
        rows.push(("Watches", format!("{source}: {}", watch.target)));
        if let Some(id) = &watch.connector_id {
            // Names repeat; the slug (as in the agent's tool names) tells connectors apart.
            let named: Option<(String, String)> =
                sqlx::query_as("SELECT name, slug FROM connectors WHERE id = $1")
                    .bind(id)
                    .fetch_optional(db.pool())
                    .await?;
            let connector =
                named.map_or_else(|| id.clone(), |(name, slug)| format!("{name} ({slug})"));
            rows.push(("Connector", connector));
        }
        if let Some(arguments) = &watch.arguments {
            rows.push(("Arguments", arguments.to_string()));
        }
        let every = match watch.interval_minutes {
            1 => "1 minute".to_owned(),
            minutes => format!("{minutes} minutes"),
        };
        rows.push(("Checks every", every));
        if !watch.fields.is_empty() {
            rows.push(("Compares", watch.fields.join(", ")));
        }
    }
    if !trigger.message.is_empty() {
        rows.push(("Message", trigger.message.clone()));
    }
    let state = if trigger.enabled { "On" } else { "Paused" };
    rows.push((STATE, state.to_owned()));
    Ok(rows)
}
