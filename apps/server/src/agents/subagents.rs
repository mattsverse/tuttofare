//! Sub-agents: agents an agent starts for one task, so the work does not block its own
//! conversation.
//!
//! A sub-agent is an ordinary agent row with a parent (`parent_id`) and a task, run by the same
//! [`Supervisor`], so people can open its conversation like any other. It shares the working
//! directory and computer of the agent at the top of its tree, unless its parent started it on a
//! separate computer (see [`outputs`]): then it gets an empty working directory and a fresh
//! computer of its own, deleted with it. It uses its parent's model, instructions
//! and connectors unless told otherwise, and gets a smaller tool set: no schedules, watches, profile
//! changes or messages to other agents, and no questions for the person (the parent orchestrates
//! it, so it asks the parent with `message_parent`).
//!
//! Every time a sub-agent settles, its last message becomes its report: it is stored in the row
//! and delivered to the parent as a message. A sub-agent that stays idle for [`IDLE_STOP`] is
//! stopped; a message from its parent starts it again, and pi resumes its conversation. One that
//! finished its task and got no new work for [`CLEAN_UP_AFTER`] is deleted with its conversation
//! (its report stays in the parent's). Failed and cancelled ones stay until someone clears them,
//! except failed ones on a separate computer, which go like finished ones.
//!
//! Only [`MAX_DEPTH`] levels are allowed today. Nothing else assumes one level: ancestors are found
//! by walking `parent_id`, the shared directory and computer belong to the nearest agent that has
//! its own, and stopping or deleting an agent reaches all its descendants.

mod outputs;

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    AgentFields, AgentRecord, Avatar, DesiredState, RunState, SubagentComputer, Supervisor,
    TaskState, agui,
};
use crate::computers::{DEFAULT_AUTO_SLEEP_MINUTES, NewComputer};
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::runtime::Streaming;
use crate::time::now_millis;
use crate::triggers::{self, Delivery};

/// How many levels of sub-agents may exist below an agent a person made. 1: sub-agents cannot
/// start their own.
pub const MAX_DEPTH: usize = 1;
/// A sub-agent idle this long is stopped. Its parent's next message starts it again.
pub const IDLE_STOP: Duration = Duration::from_mins(10);
/// A sub-agent done this long without new work is deleted.
pub const CLEAN_UP_AFTER: Duration = Duration::from_mins(10);
/// How often finished sub-agents are looked for.
const SWEEP_EVERY: Duration = Duration::from_mins(1);
/// The pi extension with `spawn_subagent` and friends, for agents that may have sub-agents.
pub const PARENT_EXTENSION: &str = include_str!("subagent_tools.ts");
/// The pi extension with `message_parent`, for sub-agents.
pub const CHILD_EXTENSION: &str = include_str!("parent_tools.ts");
/// How many sub-agents on a separate computer one agent may have at once, stopped ones included:
/// each keeps its computer until it is deleted.
pub const MAX_SEPARATE_COMPUTERS: usize = 3;
/// Held from counting an agent's sub-agents on a separate computer to adding one, so parallel
/// spawns cannot both take the last place.
static SEPARATE_SPAWN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// How long a message waits for its recipient to finish starting.
const START_WAIT: Duration = Duration::from_secs(30);
/// The longest task line, in characters.
const MAX_TASK: usize = 200;
/// The longest message or report, in bytes.
const MAX_MESSAGE: usize = 64 * 1024;
/// Guards the walk up `parent_id` against a cycle a hand-edited database could hold.
const MAX_WALK: usize = 16;

/// Where an agent sits in its tree.
#[derive(Debug, Clone)]
pub struct Place {
    /// 0 for an agent a person made, 1 for its sub-agents, and so on.
    pub depth: usize,
    /// The agent whose working directory and computer this one uses: itself when a person made it
    /// or it runs on a separate computer, else the nearest such ancestor.
    pub home_id: String,
}

impl Place {
    /// Whether the agent may start sub-agents of its own.
    #[must_use]
    pub const fn can_spawn(&self) -> bool {
        self.depth < MAX_DEPTH
    }

    #[must_use]
    pub const fn is_subagent(&self) -> bool {
        self.depth > 0
    }
}

/// Finds where `agent` sits by walking up its parents.
///
/// # Errors
///
/// When the database cannot be read.
pub async fn place(db: &Db, agent: &AgentRecord) -> ApiResult<Place> {
    let mut depth = 0;
    let mut home_id = has_own_home(agent).then(|| agent.id.clone());
    let mut top_id = agent.id.clone();
    let mut parent_id = agent
        .subtask
        .as_ref()
        .map(|subtask| subtask.parent_id.clone());
    while let Some(id) = parent_id {
        if depth >= MAX_WALK {
            return Err(ApiError::internal("the agent's parents form a cycle"));
        }
        depth += 1;
        let Some(parent) = super::get(db, &id).await? else {
            break;
        };
        if home_id.is_none() && has_own_home(&parent) {
            home_id = Some(parent.id.clone());
        }
        parent_id = parent.subtask.map(|subtask| subtask.parent_id);
        top_id = parent.id;
    }
    Ok(Place {
        depth,
        home_id: home_id.unwrap_or(top_id),
    })
}

/// Whether the agent has a working directory and computer of its own rather than an ancestor's.
fn has_own_home(agent: &AgentRecord) -> bool {
    agent
        .subtask
        .as_ref()
        .is_none_or(|subtask| subtask.computer == SubagentComputer::Separate)
}

fn is_separate(agent: &AgentRecord) -> bool {
    agent
        .subtask
        .as_ref()
        .is_some_and(|subtask| subtask.computer == SubagentComputer::Separate)
}

/// The agent's sub-agents, their sub-agents and so on, deepest first.
///
/// # Errors
///
/// When the database cannot be read.
pub async fn descendants(agents: &Supervisor, id: &str) -> ApiResult<Vec<String>> {
    let mut found = Vec::new();
    let mut level = vec![id.to_owned()];
    for _ in 0..MAX_WALK {
        let mut next = Vec::new();
        for parent in &level {
            next.extend(
                super::children(agents.db(), parent)
                    .await?
                    .into_iter()
                    .map(|child| child.id),
            );
        }
        if next.is_empty() {
            break;
        }
        found.extend(next.iter().cloned());
        level = next;
    }
    found.reverse();
    Ok(found)
}

/// Stops every descendant of the agent and keeps them stopped.
///
/// # Errors
///
/// When the database cannot be read or written.
pub async fn stop_descendants(agents: &Supervisor, id: &str) -> ApiResult<()> {
    for child in descendants(agents, id).await? {
        stop(agents, &child).await?;
    }
    Ok(())
}

/// Stops a sub-agent for good: marks it stopped (and cancelled if it was working) and ends its
/// process.
///
/// # Errors
///
/// When the database cannot be read or written.
pub async fn stop(agents: &Supervisor, id: &str) -> ApiResult<()> {
    let db = agents.db();
    super::set_desired_state(db, id, DesiredState::Stopped).await?;
    if let Some(agent) = super::get(db, id).await?
        && agent
            .subtask
            .is_some_and(|subtask| subtask.state == TaskState::Working)
    {
        super::set_task_state(db, id, TaskState::Cancelled, None, Some(now_millis())).await?;
    }
    agents.stop(id).await;
    Ok(())
}

/// Deletes the agent's sub-agents (and theirs) with their files.
///
/// # Errors
///
/// When the database cannot be written.
pub async fn delete_descendants(agents: &Supervisor, id: &str) -> ApiResult<()> {
    for child in descendants(agents, id).await? {
        delete(agents, &child).await?;
    }
    Ok(())
}

/// Stops one agent and deletes its row, files and computer. Its sub-agents go with the row.
///
/// # Errors
///
/// When the database cannot be written, its files deleted, or its computer removed. The row stays
/// when the computer could not be removed, so a later try (such as the next sweep) removes both.
pub async fn delete(agents: &Supervisor, id: &str) -> ApiResult<()> {
    agents.stop(id).await;
    agents.computers().destroy(id).await?;
    let space = super::get(agents.db(), id)
        .await?
        .map(|agent| agent.space_id);
    super::delete(agents.db(), id).await?;
    outputs::forget(id);
    agents
        .forget(id, space.as_deref())
        .await
        .map_err(ApiError::internal)
}

/// Forgets what Tuttofare keeps in memory about a deleted sub-agent's copied outputs.
pub fn forget_outputs(id: &str) {
    outputs::forget(id);
}

/// What the parent passes to `spawn_subagent`.
#[derive(Debug, Deserialize)]
pub struct SpawnParams {
    pub task: String,
    pub prompt: String,
    pub name: Option<String>,
    pub model: Option<String>,
    #[serde(default)]
    pub computer: SubagentComputer,
}

fn refuse(detail: impl Into<String>) -> ApiError {
    ApiError::BadRequest("invalid_subagent", detail.into())
}

fn check_message(message: &str) -> ApiResult<&str> {
    let message = message.trim();
    if message.is_empty() {
        return Err(refuse("Write a message first."));
    }
    if message.len() > MAX_MESSAGE {
        return Err(refuse("Keep the message under 64 KiB."));
    }
    Ok(message)
}

/// How many of the agent's sub-agents should be running.
async fn running_children(agents: &Supervisor, parent_id: &str) -> ApiResult<usize> {
    Ok(super::children(agents.db(), parent_id)
        .await?
        .iter()
        .filter(|child| child.desired_state == DesiredState::Running)
        .count())
}

async fn check_room(agents: &Supervisor, parent: &AgentRecord) -> ApiResult<()> {
    let limit = usize::try_from(parent.max_subagents).unwrap_or(0);
    if limit == 0 {
        return Err(refuse(
            "Sub-agents are turned off for you. The person can allow them in your settings.",
        ));
    }
    if running_children(agents, &parent.id).await? >= limit {
        return Err(refuse(format!(
            "You already have {limit} sub-agents running, your limit. Wait for one to finish, or \
             stop one with stop_subagent. Idle sub-agents stop by themselves after {} minutes.",
            IDLE_STOP.as_secs() / 60
        )));
    }
    Ok(())
}

/// Starts a sub-agent of `parent` on `params.task` and returns at once; its report arrives later
/// as a message.
///
/// # Errors
///
/// When the parent may not start one (depth or limit), or the parameters are invalid.
pub async fn spawn(
    agents: &Supervisor,
    parent: &AgentRecord,
    place: &Place,
    params: SpawnParams,
) -> ApiResult<Value> {
    if !place.can_spawn() {
        return Err(refuse("Sub-agents cannot start sub-agents of their own."));
    }
    let task = params.task.trim();
    if task.is_empty() || task.chars().count() > MAX_TASK {
        return Err(refuse(format!(
            "Describe the task in 1 to {MAX_TASK} characters."
        )));
    }
    // It heads the sub-agent's reports to its parent, and names it when no name is given.
    if task.chars().any(char::is_control) {
        return Err(refuse("Describe the task on one line."));
    }
    let prompt = check_message(&params.prompt)?.to_owned();
    check_room(agents, parent).await?;
    let (computer, reserved) = match params.computer {
        SubagentComputer::Shared => (None, None),
        SubagentComputer::Separate => {
            let reserved = SEPARATE_SPAWN.lock().await;
            let computer = separate_computer(agents, parent, place).await?;
            (Some(computer), Some(reserved))
        }
    };
    let db = agents.db();
    let (model, warning) = pick_model(agents, parent, params.model).await?;
    let name = match params.name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => super::validate_name(name)?,
        _ => task.chars().take(60).collect(),
    };
    let fields = AgentFields {
        name,
        description: task.to_owned(),
        avatar: Some(Avatar {
            style: parent.avatar.style,
            seed: uuid::Uuid::now_v7().to_string(),
        }),
        model,
        instructions: parent.instructions.clone(),
        max_subagents: super::DEFAULT_MAX_SUBAGENTS,
        subagent_model: None,
    };
    let child = super::create_subagent(
        db,
        &parent.space_id,
        fields,
        &parent.id,
        task,
        params.computer,
    )
    .await?;
    // Counted from here on.
    drop(reserved);
    if let Some(computer) = computer
        && let Err(error) = agents.computers().create(&child.id, computer).await
    {
        super::delete(db, &child.id).await?;
        // A reader of the space's statuses may have seen it.
        agents.statuses().removed(&child.id, &parent.space_id);
        return Err(error);
    }
    crate::connectors::copy_agent_connectors(db, &parent.id, &child.id).await?;
    crate::skills::copy_agent_skills(db, &parent.id, &child.id).await?;
    agents.start(&child.id).await;

    // The warning heads its first message, so whoever opens its conversation sees it.
    let prompt = match &warning {
        Some(warning) => format!("{MODEL_FALLBACK_HEADER}{warning}]\n{prompt}"),
        None => prompt,
    };
    // Waiting for pi to start would hold up the parent's tool call; the outcome is reported.
    let (supervisor, child_id) = (agents.clone(), child.id.clone());
    tokio::spawn(async move {
        let delivery =
            triggers::deliver(supervisor.db(), &supervisor, &child_id, &prompt, START_WAIT).await;
        if let Delivery::Delivered | Delivery::Queued = delivery {
            return;
        }
        let error = format!("It could not take the task: {}.", delivery.describe());
        if let Err(failure) = fail(&supervisor, &child_id, &error).await {
            tracing::warn!(agent = %child_id, %failure, "could not report a failed sub-agent");
        }
    });

    let result = json!({
        "id": child.id,
        "name": child.name,
        "task": task,
        "model": child.model,
        "state": TaskState::Working,
        "computer": params.computer,
        "warning": warning,
        "note": "It works on its own. Its report arrives as a message when it finishes; keep working meanwhile.",
    });
    Ok(result)
}

/// The computer a sub-agent on a separate computer gets: one like the parent's (same provider, image
/// and auto-sleep), else one on the space's default provider and image.
///
/// # Errors
///
/// When the parent has [`MAX_SEPARATE_COMPUTERS`] already, or no provider is available.
async fn separate_computer(
    agents: &Supervisor,
    parent: &AgentRecord,
    place: &Place,
) -> ApiResult<NewComputer> {
    let separate = super::children(agents.db(), &parent.id)
        .await?
        .iter()
        .filter(|child| is_separate(child))
        .count();
    if separate >= MAX_SEPARATE_COMPUTERS {
        return Err(refuse(format!(
            "You already have {MAX_SEPARATE_COMPUTERS} sub-agents on a separate computer, the \
             limit. Give one of them the work with message_subagent, start this one on your \
             computer, or wait: a finished one is deleted with its computer {} minutes after its \
             report. Stopped ones keep theirs until the person clears them.",
            CLEAN_UP_AFTER.as_secs() / 60
        )));
    }
    let computers = agents.computers();
    let new = match computers.settings(&place.home_id).await? {
        Some(settings) => settings,
        None => NewComputer {
            provider: computers.default_provider(&parent.space_id).await?,
            image: None,
            auto_sleep_minutes: DEFAULT_AUTO_SLEEP_MINUTES,
        },
    };
    let info = computers
        .provider_info(new.provider, &parent.space_id)
        .await?;
    if !info.available {
        return Err(ApiError::Unavailable(
            "computer_unavailable",
            format!(
                "No separate computer: {} is not available ({}).",
                info.name,
                info.detail.unwrap_or_default()
            ),
        ));
    }
    Ok(new)
}

/// Heads a sub-agent's first message when it could not start on the sub-agent model the person
/// set, followed by why and `]`. The web app reads it back (`apps/web/src/lib/subagents.ts`).
const MODEL_FALLBACK_HEADER: &str = "[model fallback: ";

/// The model a new sub-agent starts on: the one the parent asked for, else the sub-agent model the
/// person set for the parent, else the parent's own. An unavailable sub-agent model falls back to
/// the parent's, with a warning saying so; an unavailable model the parent asked for is refused.
async fn pick_model(
    agents: &Supervisor,
    parent: &AgentRecord,
    asked: Option<String>,
) -> ApiResult<(String, Option<String>)> {
    let (secrets, db, space_id) = (agents.secrets(), agents.db(), parent.space_id.as_str());
    if let Some(model) = asked {
        let model = super::validate_model(&model)?;
        crate::providers::check_model(secrets, db, space_id, &model).await?;
        return Ok((model, None));
    }
    let Some(preferred) = &parent.subagent_model else {
        return Ok((parent.model.clone(), None));
    };
    // Unlike an agent a person starts, which shows why it cannot start, a sub-agent should run.
    let available = match crate::providers::check_model(secrets, db, space_id, preferred).await {
        Ok(()) => crate::providers::check_key(secrets, db, space_id, preferred).await,
        missing => missing,
    };
    match available {
        Ok(()) => Ok((preferred.clone(), None)),
        Err(ApiError::BadRequest(_, reason)) => {
            let reason: String = reason.chars().filter(|c| !c.is_control()).collect();
            Ok((
                parent.model.clone(),
                Some(format!(
                    "The sub-agent model {preferred} is unavailable ({reason}), so it runs on {} instead.",
                    parent.model
                )),
            ))
        }
        Err(error) => Err(error),
    }
}

/// The parent's sub-agents as the parent sees them.
///
/// # Errors
///
/// When the database cannot be read.
pub async fn list(agents: &Supervisor, parent: &AgentRecord) -> ApiResult<Value> {
    let children = super::children(agents.db(), &parent.id).await?;
    Ok(json!(
        children
            .iter()
            .map(|child| {
                let status = agents.status(&child.id);
                let subtask = child.subtask.as_ref();
                json!({
                    "id": child.id,
                    "name": child.name,
                    "task": subtask.map(|subtask| subtask.task.as_str()),
                    "state": subtask.map(|subtask| subtask.state),
                    "computer": subtask.map(|subtask| subtask.computer),
                    "running": child.desired_state == DesiredState::Running,
                    "busy": status.busy,
                    // Its questions go to the person directly (ask_user), not through you.
                    "waiting_for_person": !status.pending_input.is_empty(),
                    "error": status.last_error.filter(|_| status.state == RunState::Backoff),
                    "report": subtask.and_then(|subtask| subtask.result.as_deref()),
                    "finished_at": subtask.and_then(|subtask| subtask.finished_at),
                })
            })
            .collect::<Vec<_>>()
    ))
}

/// One of the parent's sub-agents, by id or exact name.
async fn own_child(agents: &Supervisor, parent: &AgentRecord, to: &str) -> ApiResult<AgentRecord> {
    let to = to.trim();
    let children = super::children(agents.db(), &parent.id).await?;
    let by_id = children.iter().find(|child| child.id == to);
    let found = by_id.or_else(|| {
        let named: Vec<&AgentRecord> = children
            .iter()
            .filter(|child| child.name.eq_ignore_ascii_case(to))
            .collect();
        match named.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    });
    found.cloned().ok_or_else(|| {
        refuse(format!(
            "You have no sub-agent `{to}`. Call list_subagents for their ids."
        ))
    })
}

/// Sends a message from the parent to one of its sub-agents, starting it again if it was stopped.
/// `urgent` steers it: the message reaches it after its current step, not after all its work.
///
/// # Errors
///
/// When it is not the parent's sub-agent, the message is invalid, or the limit is reached.
pub async fn message_child(
    agents: &Supervisor,
    parent: &AgentRecord,
    to: &str,
    message: &str,
    urgent: bool,
) -> ApiResult<Value> {
    let message = check_message(message)?;
    let child = own_child(agents, parent, to).await?;
    let db = agents.db();
    if child.desired_state == DesiredState::Stopped {
        check_room(agents, parent).await?;
        super::set_desired_state(db, &child.id, DesiredState::Running).await?;
        agents.start(&child.id).await;
    }
    super::assign_task(db, &child.id).await?;
    let text = format!(
        "[message from your parent agent \"{}\"]\n{message}",
        parent.name
    );
    let streaming = if urgent {
        Streaming::Steer
    } else {
        Streaming::FollowUp
    };
    let delivery = triggers::deliver_as(db, agents, &child.id, &text, START_WAIT, streaming).await;
    let outcome = delivery_outcome(&delivery, &child.name)?;
    Ok(json!({"to": child.id, "name": child.name, "outcome": outcome}))
}

/// Stops one of the parent's sub-agents. It keeps its conversation; a message starts it again.
///
/// # Errors
///
/// When it is not the parent's sub-agent.
pub async fn stop_child(agents: &Supervisor, parent: &AgentRecord, id: &str) -> ApiResult<Value> {
    let child = own_child(agents, parent, id).await?;
    stop_descendants(agents, &child.id).await?;
    stop(agents, &child.id).await?;
    Ok(json!({"stopped": child.id, "name": child.name}))
}

/// Sends a message from a sub-agent to its parent.
///
/// # Errors
///
/// When the agent has no parent, the message is invalid, or the parent is stopped.
pub async fn message_parent(
    agents: &Supervisor,
    child: &AgentRecord,
    message: &str,
) -> ApiResult<Value> {
    let message = check_message(message)?;
    let Some(subtask) = &child.subtask else {
        return Err(refuse("You are not a sub-agent, so you have no parent."));
    };
    let text = format!(
        "[message from sub-agent \"{}\" ({}). Answer with message_subagent.]\n{message}",
        child.name, child.id
    );
    let delivery =
        triggers::deliver(agents.db(), agents, &subtask.parent_id, &text, START_WAIT).await;
    let outcome = delivery_outcome(&delivery, "Your parent")?;
    Ok(json!({"outcome": outcome}))
}

fn delivery_outcome(delivery: &Delivery, name: &str) -> ApiResult<&'static str> {
    match delivery {
        Delivery::Delivered => Ok("delivered"),
        Delivery::Queued => Ok("queued: it will read it after its current work"),
        Delivery::AgentStopped => Err(refuse(format!("{name} is stopped."))),
        Delivery::NotReady => Err(ApiError::Unavailable(
            "agent_not_ready",
            format!("{name} is not ready yet. Try again in a minute."),
        )),
        Delivery::Failed(error) => Err(ApiError::internal(error.clone())),
    }
}

/// The text of the last assistant message in pi's history, and whether it ended in an error.
fn last_reply(history: &[Value]) -> Option<(String, bool)> {
    let message = history
        .iter()
        .rev()
        .find(|message| message["role"] == "assistant")?;
    if message["stopReason"] == "error" {
        let error = message["errorMessage"]
            .as_str()
            .unwrap_or("The model returned an error.");
        return Some((error.to_owned(), true));
    }
    Some((agui::message_text(message), false))
}

fn clip(mut text: String) -> String {
    if text.len() > MAX_MESSAGE {
        let mut end = MAX_MESSAGE;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[report cut at 64 KiB]");
    }
    text
}

/// Called whenever an agent settles, with when (epoch milliseconds) and pi's history when it could
/// be read. For sub-agents, records the report, delivers it to the parent and schedules the idle
/// stop.
pub async fn settled(agents: Supervisor, id: String, at: i64, history: Option<Vec<Value>>) {
    if let Err(error) = report(&agents, &id, at, history.as_deref()).await {
        tracing::warn!(agent = %id, %error, "could not report a sub-agent's work");
    }
}

async fn report(
    agents: &Supervisor,
    id: &str,
    settled_at: i64,
    history: Option<&[Value]>,
) -> ApiResult<()> {
    let db = agents.db();
    let Some(child) = super::get(db, id).await? else {
        return Ok(());
    };
    let Some(subtask) = &child.subtask else {
        return Ok(());
    };
    schedule_idle_stop(agents, id);
    if subtask.state == TaskState::Cancelled {
        return Ok(());
    }
    let (text, failed) = history.and_then(last_reply).unwrap_or_default();
    let mut text = clip(if text.trim().is_empty() {
        "(It ended without a final message.)".to_owned()
    } else {
        text.trim().to_owned()
    });
    add_outputs(agents, &child, settled_at, &mut text).await;
    let state = if failed {
        TaskState::Failed
    } else {
        TaskState::Done
    };
    // Collecting outputs can take minutes. One stopped meanwhile stays cancelled, unreported. One
    // given new work meanwhile stays working on it: the report of what it finished still goes to
    // the parent, but does not mark the new work done.
    if !super::finish_task(db, id, settled_at, state, &text).await?
        && gone_or_cancelled(db, id).await?
    {
        return Ok(());
    }
    let verb = if failed { "failed" } else { "finished" };
    let message = format!(
        "[sub-agent \"{}\" ({}) {verb}: {}]\n{text}",
        child.name, child.id, subtask.task
    );
    let delivery = triggers::deliver(db, agents, &subtask.parent_id, &message, START_WAIT).await;
    if !matches!(delivery, Delivery::Delivered | Delivery::Queued) {
        tracing::info!(agent = %id, outcome = %delivery.describe(), "a sub-agent's report was not delivered");
    }
    Ok(())
}

/// Copies a sub-agent's `outputs/` to its parent's working directory when it runs on a separate
/// computer, and adds what happened to its report.
async fn add_outputs(agents: &Supervisor, child: &AgentRecord, at: i64, report: &mut String) {
    let Some(subtask) = child.subtask.as_ref().filter(|_| is_separate(child)) else {
        return;
    };
    let note = match super::get(agents.db(), &subtask.parent_id).await {
        Ok(Some(parent)) => match place(agents.db(), &parent).await {
            Ok(place) => outputs::collect(agents, child, &place.home_id, at).await,
            Err(error) => outputs::failed(child, &error.to_string()),
        },
        Ok(None) => return,
        Err(error) => outputs::failed(child, &error.to_string()),
    };
    report.push_str("\n\n");
    report.push_str(&note);
}

/// Called when an agent's pi exited on its own.
///
/// A sub-agent on a separate computer that was working fails, as if its run ended in an error,
/// rather than resuming: its parent hears of it and its computer is deleted with it.
pub async fn crashed(agents: Supervisor, id: String) {
    let separate = super::get(agents.db(), &id)
        .await
        .ok()
        .flatten()
        .is_some_and(|agent| is_separate(&agent));
    if !separate {
        return;
    }
    let error = agents.status(&id).last_error.unwrap_or_default();
    let error = format!("It crashed: {error}");
    if let Err(failure) = fail(&agents, &id, &error).await {
        tracing::warn!(agent = %id, %failure, "could not report a crashed sub-agent");
    }
}

/// Whether the sub-agent was deleted or stopped (cancelled).
async fn gone_or_cancelled(db: &Db, id: &str) -> ApiResult<bool> {
    Ok(super::get(db, id)
        .await?
        .and_then(|child| child.subtask)
        .is_none_or(|subtask| subtask.state == TaskState::Cancelled))
}

/// Marks a working sub-agent failed and tells its parent why. Does nothing when it is not
/// working, such as when its failure was already reported.
async fn fail(agents: &Supervisor, id: &str, error: &str) -> ApiResult<()> {
    let db = agents.db();
    let Some(child) = super::get(db, id).await? else {
        return Ok(());
    };
    let Some(subtask) = &child.subtask else {
        return Ok(());
    };
    let failed_at = now_millis();
    if !super::claim_failure(db, id, failed_at).await? {
        return Ok(());
    }
    super::set_desired_state(db, id, DesiredState::Stopped).await?;
    agents.stop(id).await;
    let mut error = error.to_owned();
    add_outputs(agents, &child, failed_at, &mut error).await;
    // As for a report: new work given while the outputs were collected stays working, and one
    // stopped meanwhile stays cancelled, unreported.
    if !super::finish_task(db, id, failed_at, TaskState::Failed, &error).await?
        && gone_or_cancelled(db, id).await?
    {
        return Ok(());
    }
    let message = format!(
        "[sub-agent \"{}\" ({}) failed: {}]\n{error}",
        child.name, child.id, subtask.task
    );
    triggers::deliver(db, agents, &subtask.parent_id, &message, START_WAIT).await;
    Ok(())
}

/// Deletes finished sub-agents every [`SWEEP_EVERY`], also those an earlier run of the server left.
pub fn spawn_sweeper(agents: &Supervisor) {
    let agents = agents.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(SWEEP_EVERY);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if let Err(error) = sweep(&agents, CLEAN_UP_AFTER).await {
                tracing::warn!(%error, "could not clean up finished sub-agents");
            }
        }
    });
}

/// Deletes the sub-agents that finished their task more than `after` ago and are not working on
/// anything (such as a message from the person). Returns how many were deleted.
///
/// # Errors
///
/// When the database cannot be read or written.
pub async fn sweep(agents: &Supervisor, after: Duration) -> ApiResult<usize> {
    let after = i64::try_from(after.as_millis()).unwrap_or(i64::MAX);
    let ids = super::done_subagents(agents.db(), now_millis().saturating_sub(after)).await?;
    let mut deleted = 0;
    for id in ids {
        if agents.status(&id).busy {
            continue;
        }
        // One that cannot go now (its computer could not be removed) is tried again next time.
        let outcome = match delete_descendants(agents, &id).await {
            Ok(()) => delete(agents, &id).await,
            failed => failed,
        };
        match outcome {
            Ok(()) => deleted += 1,
            Err(error) => {
                tracing::warn!(agent = %id, %error, "could not delete a finished sub-agent");
            }
        }
    }
    Ok(deleted)
}

/// Stops the sub-agent after [`IDLE_STOP`] unless it worked again meanwhile.
fn schedule_idle_stop(agents: &Supervisor, id: &str) {
    let settled_at = agents.status(id).settled_at;
    let (agents, id) = (agents.clone(), id.to_owned());
    tokio::spawn(async move {
        tokio::time::sleep(IDLE_STOP).await;
        let status = agents.status(&id);
        if status.busy || status.settled_at != settled_at || status.state != RunState::Running {
            return;
        }
        let stopped = super::set_desired_state(agents.db(), &id, DesiredState::Stopped).await;
        if let Err(error) = stopped {
            tracing::warn!(agent = %id, %error, "could not stop an idle sub-agent");
            return;
        }
        agents.stop(&id).await;
    });
}

/// Text added to a sub-agent's system prompt.
#[must_use]
pub fn instructions(parent: &AgentRecord, task: &str, computer: SubagentComputer) -> String {
    let place = match computer {
        SubagentComputer::Shared => format!(
            "- Your working directory (and computer, if you have one) is shared with \"{}\" and \
               its other sub-agents: change only what your task needs.",
            parent.name
        ),
        SubagentComputer::Separate => format!(
            "- You run on a separate computer of your own, deleted with you: do all your work there \
               with the computer tools. It starts empty and you cannot reach the files of \
               \"{parent}\", so fetch what you need yourself (git clone, downloads, connectors).\n\
             - Put the files \"{parent}\" should get in `/root/{dir}/` on your computer. Each \
               report copies that folder to \"{parent}\"'s working directory, replacing the \
               previous copy; nothing else comes back.",
            parent = parent.name,
            dir = outputs::DIR,
        ),
    };
    format!(
        "## You are a sub-agent\n\n\
         The agent \"{parent}\" started you for one task: {task}\n\n\
         - Work on your own. When only the person can decide, ask them with ask_user (it waits \
           for their answer); ask \"{parent}\" with message_parent instead when it can answer.\n\
         - When you are done, end with a final message that is your report: what you did, what you \
           found, and anything left open. It is sent to \"{parent}\" automatically, so do not \
           announce it with message_parent.\n\
         - To ask \"{parent}\", call message_parent with the question and end your turn; the \
           answer arrives as a new message.\n\
         {place}",
        parent = parent.name,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_last_reply() {
        let history = [
            json!({"role": "user", "content": "go"}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "Found 3 bugs."}]}),
            json!({"role": "toolResult", "content": "x"}),
        ];
        assert_eq!(last_reply(&history), Some(("Found 3 bugs.".into(), false)));
        let failed = [
            json!({"role": "assistant", "stopReason": "error", "errorMessage": "No key", "content": []}),
        ];
        assert_eq!(last_reply(&failed), Some(("No key".into(), true)));
        assert_eq!(last_reply(&[]), None);
    }

    #[test]
    fn clips_long_reports_on_a_char_boundary() {
        let text = "é".repeat(MAX_MESSAGE);
        let clipped = clip(text);
        assert!(clipped.ends_with("[report cut at 64 KiB]"));
        assert!(clipped.len() <= MAX_MESSAGE + 30);
    }

    #[test]
    fn extensions_use_the_tool_title() {
        for extension in [PARENT_EXTENSION, CHILD_EXTENSION] {
            assert!(extension.contains(&format!(
                "const CALL_TITLE = '{}'",
                super::super::tools::CALL_TITLE
            )));
        }
    }
}
