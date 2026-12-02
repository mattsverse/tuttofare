//! Tools an agent uses to manage itself (its description, its avatar, its schedules, watches,
//! skills, connectors and memories), to use its computer and to message the other agents of its
//! space.
//!
//! The pi extension in `tools.ts` reaches them over pi's dialog protocol, so it needs no network
//! access or credentials: each call opens an `editor` dialog titled [`CALL_TITLE`] whose `prefill`
//! is `{"tool": …, "params": {…}}`. The supervisor answers that dialog itself instead of showing it
//! to a person, with `{"ok": true, "result": …}` or `{"ok": false, "error": "…"}` as the value.
//! A call can only reach the agent whose process sent it.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::subagents::{self, Place, SpawnParams};
use super::{AgentRecord, Avatar, AvatarStyle, DesiredState, InputRequest, SkillDraft, Supervisor};
use crate::computers::{Computers, TakeoverOutcome};
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::memories;
use crate::skills::{self, Author, SkillFields};
use crate::time::now_millis;
use crate::triggers::{
    self, CreateTriggerRequest, Delivery, Trigger, TriggerKind, UpdateTriggerRequest, Watch,
    WatchSource,
};

/// The pi extension that registers the tools. Written to the agent's extensions on every start.
pub const EXTENSION: &str = include_str!("tools.ts");
/// The dialog title that marks a tool call. `tools.ts` uses the same string.
pub const CALL_TITLE: &str = "tuttofare:tool";

/// A tool call the agent's pi made: the dialog's id and its JSON payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub request_id: String,
    pub payload: String,
}

impl ToolCall {
    /// Reads a pi `extension_ui_request` that is a tool call rather than a question.
    #[must_use]
    pub fn from_pi(event: &Value) -> Option<Self> {
        if event["type"] != "extension_ui_request"
            || event["method"] != "editor"
            || event["title"] != CALL_TITLE
        {
            return None;
        }
        Some(Self {
            request_id: event["id"].as_str()?.to_owned(),
            payload: event["prefill"].as_str().unwrap_or_default().to_owned(),
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "tool", content = "params", rename_all = "snake_case")]
enum Call {
    GetProfile {},
    SetDescription {
        description: String,
    },
    SetAvatar {
        style: Option<AvatarStyle>,
        seed: Option<String>,
    },
    ListTriggers {},
    CreateSchedule {
        name: String,
        message: String,
        schedule: String,
        timezone: Option<String>,
        enabled: Option<bool>,
    },
    UpdateSchedule {
        id: String,
        #[serde(flatten)]
        changes: UpdateTriggerRequest,
    },
    DeleteSchedule {
        id: String,
    },
    CreateWatch {
        name: String,
        message: String,
        #[serde(flatten)]
        watch: WatchParams,
        enabled: Option<bool>,
    },
    UpdateWatch {
        id: String,
        name: Option<String>,
        message: Option<String>,
        #[serde(flatten)]
        watch: WatchParams,
        enabled: Option<bool>,
    },
    DeleteWatch {
        id: String,
    },
    CreateWebhook {
        name: String,
        message: Option<String>,
        enabled: Option<bool>,
    },
    UpdateWebhook {
        id: String,
        name: Option<String>,
        message: Option<String>,
        enabled: Option<bool>,
    },
    DeleteWebhook {
        id: String,
    },
    ListApprovals {},
    WithdrawApproval {
        id: String,
    },
    ComputerRun {
        command: String,
        timeout_seconds: Option<u64>,
    },
    ComputerReadFile {
        path: String,
    },
    ComputerWriteFile {
        path: String,
        content: String,
    },
    ComputerSleep {},
    ListSkills {},
    SaveSkill {
        name: String,
        description: String,
        body: String,
    },
    DeleteSkill {
        name: String,
    },
    /// A skill written up from what a person showed the agent, for them to edit and save.
    ProposeSkill {
        name: String,
        description: String,
        body: String,
    },
    /// From the skills extension, before pi loads a skill: may the agent use it?
    RequestSkillUse {
        name: String,
    },
    SearchConnectors {
        #[serde(default)]
        query: String,
    },
    UseConnector {
        id: String,
    },
    AddConnector(crate::connectors::AddParams),
    RequestTakeover {
        reason: String,
    },
    /// A browser or desktop action on the computer's screen (`screen.ts`), with its arguments.
    Screen {
        action: String,
        #[serde(default)]
        args: serde_json::Map<String, Value>,
    },
    Remember {
        content: String,
        pinned: Option<bool>,
    },
    Recall {
        #[serde(default)]
        query: String,
        limit: Option<i64>,
    },
    UpdateMemory {
        id: String,
        content: Option<String>,
        pinned: Option<bool>,
    },
    Forget {
        id: String,
    },
    ListAgents {},
    SendMessage {
        to: String,
        message: String,
    },
    SpawnSubagent(SpawnParams),
    ListSubagents {},
    MessageSubagent {
        id: String,
        message: String,
        urgent: Option<bool>,
    },
    StopSubagent {
        id: String,
    },
    MessageParent {
        message: String,
    },
}

/// Who may use a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Audience {
    /// Agents a person made: managing themselves and messaging other agents.
    TopLevel,
    /// Every agent (the computer tools; the agent reaches its tree's computer).
    Everyone,
    /// Agents that may have sub-agents.
    Parents,
    /// Sub-agents.
    Subagents,
}

impl Call {
    const fn audience(&self) -> Audience {
        match self {
            Self::ComputerRun { .. }
            | Self::ComputerReadFile { .. }
            | Self::ComputerWriteFile { .. }
            | Self::ComputerSleep {}
            | Self::Screen { .. }
            | Self::RequestSkillUse { .. } => Audience::Everyone,
            Self::SpawnSubagent(_)
            | Self::ListSubagents {}
            | Self::MessageSubagent { .. }
            | Self::StopSubagent { .. } => Audience::Parents,
            Self::MessageParent { .. } => Audience::Subagents,
            _ => Audience::TopLevel,
        }
    }
}

/// The screen actions `tuttofare-drive` runs.
const SCREEN_ACTIONS: [&str; 17] = [
    "browser_navigate",
    "browser_snapshot",
    "browser_click",
    "browser_type",
    "browser_press",
    "browser_select",
    "browser_scroll",
    "browser_tabs",
    "browser_wait",
    "browser_dialog",
    "browser_screenshot",
    "desktop_screenshot",
    "desktop_click",
    "desktop_type",
    "desktop_key",
    "desktop_scroll",
    "desktop_drag",
];
/// The screen actions only models that see images get: those that work from screenshots.
const IMAGE_ACTIONS: [&str; 7] = [
    "browser_screenshot",
    "desktop_screenshot",
    "desktop_click",
    "desktop_type",
    "desktop_key",
    "desktop_scroll",
    "desktop_drag",
];
/// How long a screen action waits while a person has control.
const SCREEN_WAIT: Duration = Duration::from_mins(15);

/// How long `request_takeover` waits for a person.
const TAKEOVER_WAIT: Duration = Duration::from_hours(1);
/// The longest takeover reason, in bytes.
const MAX_TAKEOVER_REASON: usize = 2000;

/// The longest message an agent may send another, in bytes.
const MAX_MESSAGE: usize = 64 * 1024;
/// How long a message waits for its recipient to finish starting.
const MESSAGE_WAIT: Duration = Duration::from_secs(10);

/// A watch as the agent describes it. Omitted fields keep their value on an update. The agent names
/// a connector by the slug in its tools' names (`mcp__<slug>__…`), not by id.
#[derive(Deserialize)]
struct WatchParams {
    source: Option<WatchSource>,
    target: Option<String>,
    connector: Option<String>,
    arguments: Option<Value>,
    interval_minutes: Option<i64>,
    fields: Option<Vec<String>>,
}

impl WatchParams {
    const fn is_empty(&self) -> bool {
        self.source.is_none()
            && self.target.is_none()
            && self.connector.is_none()
            && self.arguments.is_none()
            && self.interval_minutes.is_none()
            && self.fields.is_none()
    }
}

/// The watch `params` describe on top of `base`. An agent may only watch its own computer and the
/// connectors it uses.
async fn watch_from(
    db: &Db,
    computers: &Computers,
    agent_id: &str,
    base: Option<&Watch>,
    params: WatchParams,
) -> ApiResult<Watch> {
    let missing =
        |what: &str| ApiError::BadRequest("invalid_watch", format!("Give the watch's {what}."));
    let source = params
        .source
        .or_else(|| base.map(|w| w.source))
        .ok_or_else(|| missing("source"))?;
    // Another source's target, connector or arguments mean nothing for this one.
    let base = base.filter(|w| w.source == source);
    let connector_id = match params.connector {
        Some(slug) => Some(
            crate::connectors::agent_connector_id(db, agent_id, slug.trim())
                .await?
                .ok_or_else(|| {
                    ApiError::BadRequest(
                        "invalid_watch",
                        format!(
                            "You do not use a connector named `{slug}`. Name one from your tools, \
                             as in mcp__<connector>__<tool>."
                        ),
                    )
                })?,
        ),
        None => base.and_then(|w| w.connector_id.clone()),
    };
    if source == WatchSource::Tool {
        let usable = match &connector_id {
            Some(id) => crate::connectors::agent_uses(db, agent_id, id).await?,
            None => false,
        };
        if !usable {
            return Err(missing("connector, one of those you use"));
        }
    }
    let watch = Watch {
        source,
        target: params
            .target
            .or_else(|| base.map(|w| w.target.clone()))
            .ok_or_else(|| missing("target"))?,
        connector_id,
        arguments: params
            .arguments
            .or_else(|| base.and_then(|w| w.arguments.clone())),
        interval_minutes: params
            .interval_minutes
            .or_else(|| base.map(|w| w.interval_minutes))
            .unwrap_or(triggers::watch::DEFAULT_INTERVAL_MINUTES),
        fields: params
            .fields
            .or_else(|| base.map(|w| w.fields.clone()))
            .unwrap_or_default(),
    };
    triggers::watch::check_computer(computers, agent_id, &watch).await?;
    Ok(watch)
}

/// Runs a tool call for `agent_id` and returns the dialog answer.
pub async fn run(agents: &Supervisor, agent_id: &str, payload: &str) -> Value {
    let request_id = uuid::Uuid::now_v7().to_string();
    run_call(agents, agent_id, &request_id, payload).await
}

/// Runs the tool call `request_id` (pi's dialog) for `agent_id` and returns the dialog answer.
/// Calls that wait for a person show up under that id in `status.pending_input`.
pub async fn run_call(
    agents: &Supervisor,
    agent_id: &str,
    request_id: &str,
    payload: &str,
) -> Value {
    let run = agents.ended_runs(agent_id);
    run_call_in(agents, agent_id, request_id, payload, run).await
}

/// [`run_call`] for a call made in the agent's run `run` (its count of ended runs when pi asked).
/// A takeover request whose run ended meanwhile is withdrawn.
pub async fn run_call_in(
    agents: &Supervisor,
    agent_id: &str,
    request_id: &str,
    payload: &str,
    run: u64,
) -> Value {
    let outcome = match serde_json::from_str::<Call>(payload) {
        Ok(call) => dispatch(agents, agent_id, request_id, run, call).await,
        Err(error) => Err(ApiError::BadRequest(
            "invalid_tool_call",
            format!("Tuttofare could not read the tool call: {error}"),
        )),
    };
    match outcome {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(ApiError::Internal(error)) => {
            tracing::warn!(agent = %agent_id, %error, "agent tool failed");
            json!({"ok": false, "error": "Tuttofare failed to do that. Try again later."})
        }
        Err(ApiError::NotFound) => json!({"ok": false, "error": "There is no such trigger."}),
        Err(
            ApiError::BadRequest(_, detail)
            | ApiError::Conflict(_, detail)
            | ApiError::Unavailable(_, detail),
        ) => json!({"ok": false, "error": detail}),
        Err(error) => json!({"ok": false, "error": error.to_string()}),
    }
}

/// Refuses a tool the agent was not given, in case its pi calls one anyway.
fn check_audience(call: &Call, place: &Place) -> ApiResult<()> {
    let allowed = match call.audience() {
        Audience::Everyone => true,
        Audience::TopLevel => !place.is_subagent(),
        Audience::Parents => place.can_spawn(),
        Audience::Subagents => place.is_subagent(),
    };
    if allowed {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "tool_not_available",
            "You do not have that tool.".into(),
        ))
    }
}

async fn dispatch(
    agents: &Supervisor,
    agent_id: &str,
    request_id: &str,
    run: u64,
    call: Call,
) -> ApiResult<Value> {
    let db = agents.db();
    let agent = super::get(db, agent_id)
        .await?
        .ok_or_else(|| ApiError::internal("the agent no longer exists"))?;
    let place = subagents::place(db, &agent).await?;
    check_audience(&call, &place)?;
    // A sub-agent uses the computer of the agent at the top of its tree, or its own.
    let computer_id = place.home_id.as_str();
    let profile = |description: &str, avatar: &Avatar| {
        json!({
            "name": agent.name,
            "description": description,
            "avatar": avatar,
            "avatar_styles": AvatarStyle::ALL,
        })
    };
    match call {
        Call::GetProfile {} => Ok(profile(&agent.description, &agent.avatar)),
        Call::SetDescription { description } => {
            let description = super::validate_description(&description)?;
            super::update_profile(db, agent_id, &description, &agent.avatar).await?;
            Ok(profile(&description, &agent.avatar))
        }
        Call::SetAvatar { style, seed } => {
            let avatar = super::validate_avatar(&Avatar {
                style: style.unwrap_or(agent.avatar.style),
                seed: seed.unwrap_or_else(|| agent.avatar.seed.clone()),
            })?;
            super::update_profile(db, agent_id, &agent.description, &avatar).await?;
            Ok(profile(&agent.description, &avatar))
        }
        Call::ListTriggers {} => Ok(json!(triggers::list_for_agent(db, agent_id).await?)),
        call @ (Call::CreateSchedule { .. }
        | Call::UpdateSchedule { .. }
        | Call::DeleteSchedule { .. }
        | Call::CreateWatch { .. }
        | Call::UpdateWatch { .. }
        | Call::DeleteWatch { .. }
        | Call::CreateWebhook { .. }
        | Call::UpdateWebhook { .. }
        | Call::DeleteWebhook { .. }) => dispatch_trigger(agents, &agent, call).await,
        Call::ListApprovals {} => Ok(json!(crate::approvals::list_for_agent(db, agent_id).await?)),
        Call::WithdrawApproval { id } => {
            let approval = crate::approvals::withdraw(db, agent_id, &id).await?;
            Ok(json!({"withdrawn": approval.id}))
        }
        call @ (Call::ComputerRun { .. }
        | Call::ComputerReadFile { .. }
        | Call::ComputerWriteFile { .. }
        | Call::ComputerSleep {}) => dispatch_computer(agents.computers(), computer_id, call).await,
        Call::Screen { action, args } => {
            screen(agents, &agent, computer_id, run, &action, args).await
        }
        Call::RequestTakeover { reason } => {
            request_takeover(agents, agent_id, computer_id, (request_id, run), &reason).await
        }
        call @ (Call::Remember { .. }
        | Call::Recall { .. }
        | Call::UpdateMemory { .. }
        | Call::Forget { .. }) => dispatch_memory(agents, agent_id, call).await,
        Call::ListAgents {} => list_agents(db, &agent).await,
        Call::SendMessage { to, message } => send_message(agents, &agent, &to, &message).await,
        call @ (Call::SearchConnectors { .. }
        | Call::UseConnector { .. }
        | Call::AddConnector(_)) => dispatch_connector(agents, &agent, call).await,
        call @ (Call::ListSkills {}
        | Call::SaveSkill { .. }
        | Call::DeleteSkill { .. }
        | Call::RequestSkillUse { .. }) => dispatch_skill(agents, &agent, call).await,
        Call::ProposeSkill {
            name,
            description,
            body,
        } => propose_skill(agents, &agent, &name, &description, &body).await,
        call @ (Call::SpawnSubagent(_)
        | Call::ListSubagents {}
        | Call::MessageSubagent { .. }
        | Call::StopSubagent { .. }
        | Call::MessageParent { .. }) => dispatch_subagent(agents, &agent, &place, call).await,
    }
}

/// The computer tools, on the computer `computer_id` owns.
async fn dispatch_computer(
    computers: &Computers,
    computer_id: &str,
    call: Call,
) -> ApiResult<Value> {
    match call {
        Call::ComputerRun {
            command,
            timeout_seconds,
        } => Ok(json!(
            computers
                .run(computer_id, &command, timeout_seconds)
                .await?
        )),
        Call::ComputerReadFile { path } => {
            Ok(json!(computers.read_file(computer_id, &path).await?))
        }
        Call::ComputerWriteFile { path, content } => {
            let written = computers.write_file(computer_id, &path, &content).await?;
            Ok(json!({"path": path, "bytes_written": written}))
        }
        Call::ComputerSleep {} => {
            let computer = computers.sleep(computer_id).await?;
            Ok(json!({"state": computer.state}))
        }
        _ => Err(ApiError::internal("not a computer tool")),
    }
}

/// The memory tools, on the agent's own memories.
async fn dispatch_memory(agents: &Supervisor, agent_id: &str, call: Call) -> ApiResult<Value> {
    let memories = agents.memories();
    let missing = |id: &str| {
        ApiError::BadRequest(
            "unknown_memory",
            format!(
                "You have no memory `{}`. Find its id with recall.",
                id.trim()
            ),
        )
    };
    match call {
        Call::Remember { content, pinned } => {
            let memory = memories
                .remember(agent_id, &content, pinned.unwrap_or(false))
                .await?;
            Ok(json!(memory))
        }
        Call::Recall { query, limit } => {
            let limit = limit
                .unwrap_or(memories::DEFAULT_RECALL)
                .clamp(1, memories::MAX_RECALL);
            Ok(json!(memories.search(agent_id, &query, limit).await?))
        }
        Call::UpdateMemory {
            id,
            content,
            pinned,
        } => match memories
            .update(agent_id, &id, content.as_deref(), pinned)
            .await
        {
            Err(ApiError::NotFound) => Err(missing(&id)),
            outcome => Ok(json!(outcome?)),
        },
        Call::Forget { id } => match memories.forget(agent_id, &id).await {
            Err(ApiError::NotFound) => Err(missing(&id)),
            outcome => {
                outcome?;
                Ok(json!({"forgotten": id.trim()}))
            }
        },
        _ => Err(ApiError::internal("not a memory tool")),
    }
}

/// Choices on the question before an agent saves or deletes a skill.
const APPROVE: &str = "Approve";
/// Choices on the question before an agent uses a skill.
const ALLOW: &str = "Allow";
const ALWAYS_ALLOW: &str = "Always allow";
const DENY: &str = "Deny";

/// The skill tools. An agent sees every skill of its space, uses those turned on for it once a
/// person allows each use (or always allowed the skill), and may save, change or delete only its
/// own skills, each time with a person's approval.
async fn dispatch_skill(agents: &Supervisor, agent: &AgentRecord, call: Call) -> ApiResult<Value> {
    let db = agents.db();
    let refuse = |detail: String| ApiError::BadRequest("invalid_skill", detail);
    let mine = |skill: &skills::Skill| skill.created_by_agent_id.as_deref() == Some(&agent.id);
    match call {
        Call::ListSkills {} => {
            let used = skills::ids_for_agent(db, &agent.id).await?;
            let all = skills::list(db, &agent.space_id).await?;
            Ok(json!(
                all.iter()
                    .map(|skill| json!({
                        "name": skill.name,
                        "description": skill.description,
                        "enabled": used.contains(&skill.id),
                        "saved_by_you": mine(skill),
                    }))
                    .collect::<Vec<_>>()
            ))
        }
        Call::SaveSkill {
            name,
            description,
            body,
        } => {
            let fields = SkillFields::new(&name, &description, &body)?;
            let existing = skills::get_by_name(db, &agent.space_id, &fields.name).await?;
            let verb = match &existing {
                Some(skill) if !mine(skill) => {
                    return Err(refuse(format!(
                        "The skill `{}` was not saved by you, so you cannot change it. Save \
                         yours under another name.",
                        skill.name
                    )));
                }
                Some(_) => "change",
                None => "save",
            };
            approve(
                agents,
                agent,
                format!("{} wants to {verb} the skill “{}”", agent.name, fields.name),
                format!("{}\n\n{}", fields.description, fields.body),
            )
            .await?;
            // Read again: the library may have changed while the person decided.
            let (skill, outcome) =
                match skills::get_by_name(db, &agent.space_id, &fields.name).await? {
                    Some(mut skill) if mine(&skill) => {
                        skills::update(db, &mut skill, fields).await?;
                        (skill, "updated")
                    }
                    Some(skill) => {
                        return Err(refuse(format!(
                            "The skill `{}` was not saved by you, so you cannot change it. Save \
                             yours under another name.",
                            skill.name
                        )));
                    }
                    None => {
                        let skill =
                            skills::create(db, &agent.space_id, fields, Author::Agent(&agent.id))
                                .await?;
                        (skill, "created")
                    }
                };
            refresh_skills_later(agents, skills::agents_using(db, &skill.id).await?);
            Ok(json!({
                "name": skill.name,
                "outcome": outcome,
                "note": "Your skill list updates once this turn ends.",
            }))
        }
        Call::DeleteSkill { name } => {
            let skill = skills::get_by_name(db, &agent.space_id, name.trim())
                .await?
                .ok_or_else(|| refuse(format!("There is no skill named `{}`.", name.trim())))?;
            if !mine(&skill) {
                return Err(refuse(format!(
                    "The skill `{}` was not saved by you, so you cannot delete it.",
                    skill.name
                )));
            }
            approve(
                agents,
                agent,
                format!("{} wants to delete the skill “{}”", agent.name, skill.name),
                format!("{}\n\n{}", skill.description, skill.body),
            )
            .await?;
            let users = skills::agents_using(db, &skill.id).await?;
            skills::delete(db, &skill.id).await?;
            refresh_skills_later(agents, users);
            Ok(json!({"deleted": skill.name}))
        }
        Call::RequestSkillUse { name } => request_skill_use(agents, agent, &name).await,
        _ => Err(ApiError::internal("not a skill tool")),
    }
}

/// Shows a skill the agent wrote up from a demonstration as a draft, for a person to edit and
/// save (`saveSkillDraft`) or discard. Nothing is saved here.
async fn propose_skill(
    agents: &Supervisor,
    agent: &AgentRecord,
    name: &str,
    description: &str,
    body: &str,
) -> ApiResult<Value> {
    let fields = SkillFields::new(name, description, body)?;
    let taken = skills::get_by_name(agents.db(), &agent.space_id, &fields.name)
        .await?
        .is_some();
    agents.add_skill_draft(
        &agent.id,
        SkillDraft {
            id: uuid::Uuid::now_v7().to_string(),
            name: fields.name,
            description: fields.description,
            body: fields.body,
            created_at: now_millis(),
        },
    );
    let mut note = "The person sees your draft. They may edit it, then save or discard it; \
                    nothing is saved until they do. Do not save it yourself."
        .to_owned();
    if taken {
        note.push_str(" A skill of that name exists: they must rename the draft to save it.");
    }
    Ok(json!({"proposed": true, "note": note}))
}

/// Whether the agent may use the skill `name` now: at once when it is always allowed, else once a
/// person allows it. The question is the asking agent's own, a sub-agent's too, so it lives and
/// ends with that agent's work (the parent's tray points to it).
async fn request_skill_use(
    agents: &Supervisor,
    agent: &AgentRecord,
    name: &str,
) -> ApiResult<Value> {
    let db = agents.db();
    let refuse = |detail: String| ApiError::BadRequest("invalid_skill", detail);
    let skill = skills::for_agent(db, &agent.id)
        .await?
        .into_iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| refuse(format!("The skill `{name}` is not turned on for you.")))?;
    if skill.always_allowed_at.is_some() {
        return Ok(json!({"allowed": true}));
    }
    let choice = agents
        .ask_person(
            &agent.id,
            format!("{} wants to use the skill “{}”", agent.name, skill.name),
            Some(skill.description.clone()),
            &[ALLOW, ALWAYS_ALLOW, DENY],
        )
        .await;
    let allowed = match choice.as_deref() {
        Some(ALWAYS_ALLOW) => {
            if let Some(mut skill) = skills::get(db, &skill.id).await? {
                skills::set_always_allowed(db, &mut skill, true).await?;
            }
            true
        }
        Some(ALLOW) => true,
        _ => false,
    };
    Ok(json!({"allowed": allowed}))
}

/// Waits for a person to approve what the agent is about to do with a skill.
async fn approve(
    agents: &Supervisor,
    agent: &AgentRecord,
    title: String,
    message: String,
) -> ApiResult<()> {
    let choice = agents
        .ask_person(&agent.id, title, Some(message), &[APPROVE, DENY])
        .await;
    if choice.as_deref() == Some(APPROVE) {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "skill_not_approved",
            "The person did not approve this. Do not try again unless they ask you to.".into(),
        ))
    }
}

/// Refreshes the skills of `agent_ids` after the tool call is answered, so the reload never waits
/// on the call that caused it.
fn refresh_skills_later(agents: &Supervisor, agent_ids: Vec<String>) {
    let agents = agents.clone();
    tokio::spawn(async move { agents.refresh_skills(&agent_ids).await });
}

/// The connector tools (`connectors::agent_tools`).
async fn dispatch_connector(
    agents: &Supervisor,
    agent: &AgentRecord,
    call: Call,
) -> ApiResult<Value> {
    match call {
        Call::SearchConnectors { query } => {
            crate::connectors::search_connectors(agents, agent, &query).await
        }
        Call::UseConnector { id } => crate::connectors::use_connector(agents, agent, &id).await,
        Call::AddConnector(params) => crate::connectors::add_connector(agents, agent, params).await,
        _ => Err(ApiError::internal("not a connector tool")),
    }
}

/// Runs a screen action on the computer `computer_id` owns, once nobody has control of it, as part
/// of the agent's run `run`. The answer is `{"text": …, "image"?: {…}}`.
///
/// Actions on one computer take turns, the waiting included, so each is checked against control
/// and its run right before it runs. Only an action already running when a person takes control
/// finishes under them.
async fn screen(
    agents: &Supervisor,
    agent: &AgentRecord,
    computer_id: &str,
    run: u64,
    action: &str,
    params: serde_json::Map<String, Value>,
) -> ApiResult<Value> {
    let refuse = |code: &'static str, detail: String| ApiError::BadRequest(code, detail);
    if !SCREEN_ACTIONS.contains(&action) {
        return Err(refuse(
            "invalid_action",
            format!("There is no screen action `{action}`."),
        ));
    }
    let computers = agents.computers();
    if !computers.has_screen_tools(computer_id).await? {
        return Err(refuse(
            "no_screen",
            "Your computer has no screen tools. Only computers on the desktop image have them."
                .into(),
        ));
    }
    if IMAGE_ACTIONS.contains(&action) && !agents.sees_images(&agent.model).await {
        return Err(refuse(
            "no_images",
            "Your model cannot see images, so you have no screenshot tools. Use the browser tools."
                .into(),
        ));
    }
    let _turn = computers.screen_turn(computer_id).await?;
    // Waking can take minutes the first time; the checks below come after it.
    computers.wake(computer_id).await?;
    if !computers
        .controls()
        .wait_free(computer_id, SCREEN_WAIT)
        .await
    {
        let holder = computers
            .controls()
            .holder(computer_id)
            .map_or_else(|| "A person".to_owned(), |control| control.user_name);
        return Err(refuse(
            "screen_in_use",
            format!(
                "{holder} still has control of your computer's screen. Do other work, or try again \
                 later."
            ),
        ));
    }
    // The run may have been stopped while this waited: then nobody wants the action any more.
    if agents.run_over(&agent.id, run) {
        return Err(refuse(
            "stopped",
            "Stopped before the screen was free.".into(),
        ));
    }
    if computers.controls().holder(computer_id).is_some() {
        return Err(refuse(
            "screen_in_use",
            "A person took control of your computer's screen just now. Try again later.".into(),
        ));
    }
    let answer = computers
        .drive(computer_id, &json!({"action": action, "params": params}))
        .await?;
    let field = |name: &str| answer.get(name).cloned().unwrap_or(Value::Null);
    if field("ok") == Value::Bool(true) {
        Ok(json!({"text": field("text"), "image": field("image")}))
    } else {
        Err(refuse(
            "screen_action_failed",
            field("error")
                .as_str()
                .unwrap_or("The screen action failed.")
                .to_owned(),
        ))
    }
}

/// Asks a person to take over the computer `computer_id` owns, and waits until someone hands it
/// back, declines, or [`TAKEOVER_WAIT`] passes. Meanwhile the request is one of the agent's
/// `pending_input`, under the id of pi's dialog.
async fn request_takeover(
    agents: &Supervisor,
    agent_id: &str,
    computer_id: &str,
    (request_id, run): (&str, u64),
    reason: &str,
) -> ApiResult<Value> {
    let reason = reason.trim();
    if reason.is_empty() || reason.len() > MAX_TAKEOVER_REASON {
        return Err(ApiError::BadRequest(
            "invalid_reason",
            "Say what the person should do, in under 2000 bytes.".into(),
        ));
    }
    let computers = agents.computers();
    if !computers.has_screen(computer_id).await? {
        return Err(ApiError::BadRequest(
            "no_screen",
            "Your computer has no screen a person could take over.".into(),
        ));
    }
    let expires_at = now_millis() + i64::try_from(TAKEOVER_WAIT.as_millis()).unwrap_or(i64::MAX);
    // The run may have ended while this call was on its way (an abort): then nobody waits for the
    // request, so nobody is shown it either.
    let registered = agents.during_run(agent_id, run, || {
        let answer = computers
            .controls()
            .request(computer_id, agent_id, request_id);
        agents.push_input(
            agent_id,
            &InputRequest::takeover(request_id, reason, expires_at),
        );
        answer
    });
    let Some(answer) = registered else {
        tracing::debug!(agent = %agent_id, "the run ended before its takeover was registered");
        let outcome = TakeoverOutcome::Cancelled;
        return Ok(json!({"outcome": outcome.kind(), "message": outcome.message()}));
    };
    let outcome = match tokio::time::timeout(TAKEOVER_WAIT, answer).await {
        Ok(Ok(outcome)) => outcome,
        // The sender went away without an answer: nobody will hand this back.
        Ok(Err(_)) | Err(_) => TakeoverOutcome::TimedOut,
    };
    // Still open only when it timed out.
    if computers
        .controls()
        .resolve(agent_id, request_id, TakeoverOutcome::TimedOut)
    {
        tracing::debug!(agent = %agent_id, "nobody took over in time");
    }
    agents.drop_input(agent_id, request_id);
    Ok(json!({"outcome": outcome.kind(), "message": outcome.message()}))
}

/// The tools between an agent and its sub-agents.
async fn dispatch_subagent(
    agents: &Supervisor,
    agent: &AgentRecord,
    place: &Place,
    call: Call,
) -> ApiResult<Value> {
    match call {
        Call::SpawnSubagent(params) => subagents::spawn(agents, agent, place, params).await,
        Call::ListSubagents {} => subagents::list(agents, agent).await,
        Call::MessageSubagent {
            id,
            message,
            urgent,
        } => subagents::message_child(agents, agent, &id, &message, urgent.unwrap_or(false)).await,
        Call::StopSubagent { id } => subagents::stop_child(agents, agent, &id).await,
        Call::MessageParent { message } => subagents::message_parent(agents, agent, &message).await,
        _ => Err(ApiError::internal("not a sub-agent tool")),
    }
}

/// The other agents of `agent`'s space.
async fn list_agents(db: &Db, agent: &AgentRecord) -> ApiResult<Value> {
    let others = super::list(db, &agent.space_id).await?;
    Ok(json!(
        others
            .iter()
            .filter(|other| other.id != agent.id)
            .map(|other| json!({
                "id": other.id,
                "name": other.name,
                "description": other.description,
                "running": other.desired_state == DesiredState::Running,
            }))
            .collect::<Vec<_>>()
    ))
}

/// Delivers `message` from `sender` to another agent of its space, named by id or name. Agents
/// of other spaces are not found.
async fn send_message(
    agents: &Supervisor,
    sender: &AgentRecord,
    to: &str,
    message: &str,
) -> ApiResult<Value> {
    let refuse = |detail: String| ApiError::BadRequest("invalid_message", detail);
    let message = message.trim();
    if message.is_empty() {
        return Err(refuse("Write a message first.".into()));
    }
    if message.len() > MAX_MESSAGE {
        return Err(refuse("Keep the message under 64 KiB.".into()));
    }
    let to = to.trim();
    let others = super::list(agents.db(), &sender.space_id).await?;
    let by_id: Vec<&AgentRecord> = others.iter().filter(|other| other.id == to).collect();
    let matches = if by_id.is_empty() {
        others
            .iter()
            .filter(|other| other.name.to_lowercase() == to.to_lowercase())
            .collect()
    } else {
        by_id
    };
    let recipient = match matches.as_slice() {
        [] => {
            return Err(refuse(format!(
                "There is no agent named `{to}`. Call list_agents to see who you can message."
            )));
        }
        [one] => *one,
        several => {
            let ids: Vec<&str> = several.iter().map(|other| other.id.as_str()).collect();
            return Err(refuse(format!(
                "Several agents are named `{to}`. Give one of their ids: {}.",
                ids.join(", ")
            )));
        }
    };
    if recipient.id == sender.id {
        return Err(refuse("That is you. Message another agent.".into()));
    }
    let text = format!(
        "[message from agent \"{}\" ({}). To reply, call send_message with to: \"{}\".]\n{message}",
        sender.name, sender.id, sender.id
    );
    let delivery = triggers::deliver(agents.db(), agents, &recipient.id, &text, MESSAGE_WAIT).await;
    let outcome = match delivery {
        Delivery::Delivered => "delivered",
        Delivery::Queued => "queued: they will read it after their current work",
        Delivery::AgentStopped => {
            return Err(refuse(format!(
                "{} is stopped. Only the person can start it.",
                recipient.name
            )));
        }
        Delivery::NotReady => {
            return Err(ApiError::Unavailable(
                "agent_not_ready",
                format!(
                    "{} is not ready yet. Try again in a minute.",
                    recipient.name
                ),
            ));
        }
        Delivery::Failed(error) => return Err(ApiError::internal(error)),
    };
    Ok(json!({"to": recipient.id, "name": recipient.name, "outcome": outcome}))
}

/// The trigger tools. None saves anything: each asks an owner of the space to approve the change
/// (`triggers::approval`) and answers at once that it is pending.
async fn dispatch_trigger(
    agents: &Supervisor,
    agent: &AgentRecord,
    call: Call,
) -> ApiResult<Value> {
    use triggers::approval::{propose_create, propose_delete, propose_update};
    let (db, agent_id) = (agents.db(), agent.id.as_str());
    let create =
        |name, kind, message: Option<String>, enabled: Option<bool>| CreateTriggerRequest {
            name,
            kind,
            message: message.unwrap_or_default(),
            schedule: None,
            timezone: None,
            watch: None,
            enabled: enabled.unwrap_or(true),
        };
    match call {
        Call::CreateSchedule {
            name,
            message,
            schedule,
            timezone,
            enabled,
        } => {
            let request = CreateTriggerRequest {
                schedule: Some(schedule),
                timezone,
                ..create(name, TriggerKind::Schedule, Some(message), enabled)
            };
            propose_create(agents, agent, request).await
        }
        Call::UpdateSchedule { id, changes } => {
            let trigger = own_trigger(db, agent_id, &id, TriggerKind::Schedule).await?;
            let changes = UpdateTriggerRequest {
                watch: None,
                ..changes
            };
            propose_update(agents, agent, trigger, changes).await
        }
        call @ (Call::CreateWatch { .. } | Call::UpdateWatch { .. }) => {
            propose_watch(agents, agent, call).await
        }
        Call::CreateWebhook {
            name,
            message,
            enabled,
        } => {
            let request = create(name, TriggerKind::Webhook, message, enabled);
            propose_create(agents, agent, request).await
        }
        Call::UpdateWebhook {
            id,
            name,
            message,
            enabled,
        } => {
            let trigger = own_trigger(db, agent_id, &id, TriggerKind::Webhook).await?;
            let changes = UpdateTriggerRequest {
                name,
                message,
                enabled,
                ..UpdateTriggerRequest::default()
            };
            propose_update(agents, agent, trigger, changes).await
        }
        Call::DeleteSchedule { id } => {
            let trigger = own_trigger(db, agent_id, &id, TriggerKind::Schedule).await?;
            propose_delete(agents, agent, trigger).await
        }
        Call::DeleteWatch { id } => {
            let trigger = own_trigger(db, agent_id, &id, TriggerKind::Watch).await?;
            propose_delete(agents, agent, trigger).await
        }
        Call::DeleteWebhook { id } => {
            let trigger = own_trigger(db, agent_id, &id, TriggerKind::Webhook).await?;
            propose_delete(agents, agent, trigger).await
        }
        _ => Err(ApiError::internal("not a trigger tool")),
    }
}

/// [`Call::CreateWatch`] and [`Call::UpdateWatch`], proposed like the other trigger tools.
async fn propose_watch(agents: &Supervisor, agent: &AgentRecord, call: Call) -> ApiResult<Value> {
    let (db, computers, agent_id) = (agents.db(), agents.computers(), agent.id.as_str());
    match call {
        Call::CreateWatch {
            name,
            message,
            watch,
            enabled,
        } => {
            let watch = watch_from(db, computers, agent_id, None, watch).await?;
            let request = CreateTriggerRequest {
                name,
                kind: TriggerKind::Watch,
                message,
                schedule: None,
                timezone: None,
                watch: Some(watch),
                enabled: enabled.unwrap_or(true),
            };
            triggers::approval::propose_create(agents, agent, request).await
        }
        Call::UpdateWatch {
            id,
            name,
            message,
            watch,
            enabled,
        } => {
            let trigger = own_trigger(db, agent_id, &id, TriggerKind::Watch).await?;
            let watch = if watch.is_empty() {
                None
            } else {
                Some(watch_from(db, computers, agent_id, trigger.watch.as_ref(), watch).await?)
            };
            let changes = UpdateTriggerRequest {
                name,
                message,
                watch,
                enabled,
                ..UpdateTriggerRequest::default()
            };
            triggers::approval::propose_update(agents, agent, trigger, changes).await
        }
        _ => Err(ApiError::internal("not a watch tool")),
    }
}

/// The agent's own trigger of `kind`.
async fn own_trigger(db: &Db, agent_id: &str, id: &str, kind: TriggerKind) -> ApiResult<Trigger> {
    let trigger = triggers::get(db, id)
        .await?
        .filter(|trigger| trigger.agent_id == agent_id)
        .ok_or(ApiError::NotFound)?;
    let refusal = match (trigger.kind, kind) {
        (actual, wanted) if actual == wanted => return Ok(trigger),
        (TriggerKind::Webhook, _) => {
            "That trigger is a webhook: use update_webhook or delete_webhook."
        }
        (TriggerKind::Watch, _) => "That trigger is a watch: use update_watch or delete_watch.",
        (TriggerKind::Schedule, _) => {
            "That trigger is a schedule: use update_schedule or delete_schedule."
        }
    };
    Err(ApiError::BadRequest("wrong_trigger_kind", refusal.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_matches_the_server() {
        assert!(EXTENSION.contains(&format!("const CALL_TITLE = '{CALL_TITLE}'")));
        for extension in [
            crate::computers::EXTENSION,
            crate::computers::TAKEOVER_EXTENSION,
        ] {
            assert!(
                extension.contains(&format!("const CALL_TITLE = '{CALL_TITLE}'")),
                "the computer extensions use the same title"
            );
        }
        for style in AvatarStyle::ALL {
            assert!(
                EXTENSION.contains(&format!("'{}'", style.as_str())),
                "tools.ts lacks {style:?}"
            );
        }
    }

    #[test]
    fn recognizes_tool_calls() {
        let call = json!({
            "type": "extension_ui_request",
            "id": "ui-7",
            "method": "editor",
            "title": CALL_TITLE,
            "prefill": "{\"tool\":\"get_profile\",\"params\":{}}",
        });
        assert_eq!(
            ToolCall::from_pi(&call),
            Some(ToolCall {
                request_id: "ui-7".into(),
                payload: "{\"tool\":\"get_profile\",\"params\":{}}".into(),
            })
        );
        let question = json!({"type": "extension_ui_request", "id": "ui-8", "method": "editor", "title": "Edit the plan"});
        assert_eq!(ToolCall::from_pi(&question), None);
    }

    #[test]
    fn screen_calls_keep_their_arguments_apart() {
        let call: Call = serde_json::from_value(json!({
            "tool": "screen",
            "params": {"action": "browser_tabs", "args": {"action": "switch", "index": 1}},
        }))
        .unwrap();
        let Call::Screen { action, args } = call else {
            panic!("wrong call")
        };
        assert_eq!(action, "browser_tabs");
        assert_eq!(args["action"], "switch");
        assert!(
            crate::computers::SCREEN_EXTENSION.contains("{ action: spec.name, args: params }"),
            "screen.ts sends the same shape"
        );
    }

    #[test]
    fn parses_calls() {
        let call: Call = serde_json::from_value(json!({
            "tool": "update_schedule",
            "params": {"id": "t1", "enabled": false, "schedule": "0 8 * * Mon"},
        }))
        .unwrap();
        let Call::UpdateSchedule { id, changes } = call else {
            panic!("wrong call")
        };
        assert_eq!(id, "t1");
        assert_eq!(changes.enabled, Some(false));
        assert_eq!(changes.schedule.as_deref(), Some("0 8 * * Mon"));
        assert!(changes.name.is_none());
        assert!(
            serde_json::from_value::<Call>(
                json!({"tool": "set_avatar", "params": {"style": "comic"}})
            )
            .is_err()
        );
    }
}
