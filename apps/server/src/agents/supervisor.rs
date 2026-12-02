//! Keeps one pi process per running agent.
//!
//! Each running agent has a supervising task that starts pi, forwards its events, and restarts it
//! with exponential backoff when it exits on its own. An agent's event channel and conversation
//! stream ([`super::stream`]) outlive its processes, so subscribers keep them across restarts.
//!
//! Files live in `<agents_dir>/<id>/`: `home` (pi settings and credentials), `work` (the working
//! directory), `sessions` (conversation history, resumed with `--continue`) and
//! [`crate::memories::FILE`] (its memories).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use utoipa::ToSchema;

use super::agui::Chat;
use super::ask::{self, AskType, FormQuestion};
use super::statuses::StatusLog;
use super::stream::{self, Append, Log, Offset, Read, Writer};
use super::subagents;
use super::tools::{self, ToolCall};
use crate::auth::User;
use crate::computers::{self, ComputerControl, Computers, ControlChange, TakeoverOutcome};
use crate::connectors::Connectors;
use crate::db::Db;
use crate::error::ApiError;
use crate::memories::Memories;
use crate::runtime::{DIALOG_METHODS, PiProcess, RpcError, Runtime, SpawnOptions};
use crate::secrets::Secrets;
use crate::skills;
use crate::time::now_millis;
use crate::triggers::Scheduler;

const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// A process that ran this long counts as healthy, and the backoff starts over.
const STABLE_AFTER: Duration = Duration::from_secs(60);
/// How long pi gets to finish pending work after its stdin closes.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
const EVENT_BUFFER: usize = 1024;
/// How long pi may take to answer its first command before the start counts as failed.
const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// A pi extension that gives every agent an `ask_user` tool.
const ASK_USER_EXTENSION: &str = include_str!("ask_user.ts");

/// Where an agent's process is in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Stopped,
    Starting,
    Running,
    /// pi failed to start or exited; the supervisor retries after a delay.
    Backoff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AgentStatus {
    pub state: RunState,
    /// True while pi works on a prompt, from `agent_start` to `agent_settled`.
    pub busy: bool,
    /// Why the last start failed or the process exited.
    pub last_error: Option<String>,
    /// Unplanned restarts since the agent was started.
    pub restarts: u32,
    /// Questions the agent is waiting on, oldest first. Answer them with `answerInput`.
    pub pending_input: Vec<InputRequest>,
    /// When the agent last finished its work (`agent_settled`), in epoch milliseconds. Not kept
    /// across server restarts.
    pub settled_at: Option<i64>,
    /// The person in control of the agent's computer screen, if anyone. Shown on the agent that
    /// owns the computer; its sub-agents share that control.
    pub control: Option<ComputerControl>,
    /// Skills the agent wrote up from what a person showed it (Teach), oldest first, for a person
    /// to edit and save, or discard. Not kept across server restarts.
    pub skill_drafts: Vec<SkillDraft>,
}

/// A skill the agent proposes with `propose_skill`: nothing is saved until a person saves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SkillDraft {
    pub id: String,
    pub name: String,
    pub description: String,
    pub body: String,
    /// In epoch milliseconds.
    pub created_at: i64,
}

/// The most drafts an agent keeps; a new one beyond it drops the oldest.
const MAX_SKILL_DRAFTS: usize = 5;

impl Default for AgentStatus {
    fn default() -> Self {
        Self {
            state: RunState::Stopped,
            busy: false,
            last_error: None,
            restarts: 0,
            pending_input: Vec::new(),
            settled_at: None,
            control: None,
            skill_drafts: Vec::new(),
        }
    }
}

/// The kind of answer a question expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    /// One of `options`: a `value` for pi's own select, `selected` with one option for a typed
    /// `ask_user` choice. With `allow_other`, also a `note`, or a `value` in the person's own words
    /// instead.
    Select,
    /// Any of `options`, at least one (`selected`), from a typed `ask_user`. With `allow_other`, also a
    /// `note`, or a `value` in the person's own words instead.
    MultiSelect,
    /// Yes or no (`confirmed`). From `ask_user`, `options` holds the labels of the yes and no
    /// buttons, and with `allow_other` a `note` may go along, or a `value` instead.
    Confirm,
    /// One line of text (a `value`).
    Input,
    /// Multi-line text, starting from `prefill` (a `value`).
    Editor,
    /// A person to take control of the computer's screen and do what `title` says
    /// (`request_takeover`). Answer with a `value` (a note for the agent, may be empty) when done,
    /// which also hands back control, or dismiss it to decline.
    Takeover,
    /// Several typed `ask_user` questions in one form (`questions`). Answer them all at once with
    /// `answers`, one per question in order, or dismiss the form.
    Form,
}

/// A question pi asked through an extension dialog, waiting for a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct InputRequest {
    pub id: String,
    pub kind: InputKind,
    pub title: String,
    pub message: Option<String>,
    pub options: Vec<String>,
    pub placeholder: Option<String>,
    pub prefill: Option<String>,
    /// When pi gives up and answers by itself, in epoch milliseconds.
    pub expires_at: Option<i64>,
    /// Values to fill in and send as `fields` with the first option (Tuttofare's own questions
    /// only). The other options ignore them.
    pub fields: Vec<InputField>,
    /// Only an owner of the agent's space may pick an option; others may only dismiss it.
    pub owners_only: bool,
    /// A connector to sign in to. The question answers itself once someone has signed in.
    pub sign_in_connector_id: Option<String>,
    /// The person may add a `note` to their answer, or answer with a `value` in their own words.
    pub allow_other: bool,
    /// Set for a typed `ask_user` question, whose answer Tuttofare checks and hands the agent as
    /// JSON. Picks go as `selected` (one for `choice`), the person's own words as `value`.
    pub ask: Option<AskType>,
    /// The questions of a `form`, in order. Empty for other kinds.
    pub questions: Vec<FormQuestion>,
    /// When it was asked, in epoch milliseconds.
    pub asked_at: i64,
}

/// A value a person fills in with their answer, such as an API key for a connector an agent
/// adds. The agent never sees secret ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct InputField {
    /// The key it goes under in `fields`.
    pub name: String,
    pub label: String,
    pub description: Option<String>,
    /// Typed hidden, such as a password or an API key.
    pub secret: bool,
    pub required: bool,
    /// When set, the value must be one of these.
    pub options: Vec<String>,
    /// What it starts as.
    pub value: Option<String>,
    pub placeholder: Option<String>,
}

/// A question Tuttofare asks a person in an agent's conversation ([`Supervisor::ask`]).
#[derive(Debug, Clone, Default)]
pub struct Question {
    pub title: String,
    pub message: Option<String>,
    pub options: Vec<String>,
    pub fields: Vec<InputField>,
    pub owners_only: bool,
    pub sign_in_connector_id: Option<String>,
}

/// A person's answer to a [`Question`]: the option picked and, for the first option, the
/// fields filled in (by name; only those the question has).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub choice: String,
    pub fields: BTreeMap<String, String>,
}

/// What a sign-in question ([`Question::sign_in_connector_id`]) is answered with once someone
/// has signed in. It is not one of the question's options, so only Tuttofare can give it.
pub const SIGNED_IN: &str = "Signed in";

impl InputRequest {
    /// A question with `id`, asked now, and nothing else set yet.
    #[must_use]
    pub fn new(id: String) -> Self {
        Self {
            id,
            kind: InputKind::Input,
            title: String::new(),
            message: None,
            options: Vec::new(),
            placeholder: None,
            prefill: None,
            expires_at: None,
            fields: Vec::new(),
            owners_only: false,
            sign_in_connector_id: None,
            allow_other: false,
            ask: None,
            questions: Vec::new(),
            asked_at: now_millis(),
        }
    }

    /// The agent's request for a person to take over its computer, answered by Tuttofare.
    #[must_use]
    pub fn takeover(id: &str, reason: &str, expires_at: i64) -> Self {
        Self {
            kind: InputKind::Takeover,
            title: reason.to_owned(),
            expires_at: Some(expires_at),
            ..Self::new(id.to_owned())
        }
    }

    /// Reads a pi `extension_ui_request` that opens a dialog.
    fn from_pi(event: &Value) -> Option<Self> {
        let method = event["method"].as_str()?;
        if !DIALOG_METHODS.contains(&method) {
            return None;
        }
        let text = |key: &str| event[key].as_str().map(str::to_owned);
        let expires_at = event["timeout"]
            .as_i64()
            .map(|timeout| now_millis() + timeout);
        if let Some(request) = ask::from_pi(event, text("id")?, expires_at) {
            return Some(request);
        }
        let kind: InputKind = serde_json::from_value(json!(method)).ok()?;
        Some(Self {
            id: text("id")?,
            kind,
            title: text("title").unwrap_or_default(),
            message: text("message"),
            options: event["options"].as_array().map_or_default(|options| {
                options
                    .iter()
                    .filter_map(|option| option.as_str().map(str::to_owned))
                    .collect()
            }),
            placeholder: text("placeholder"),
            prefill: text("prefill"),
            expires_at,
            ..Self::new(String::new())
        })
    }
}

/// An answer to an [`InputRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputAnswer {
    Value(String),
    Confirmed(bool),
    /// The options picked for a typed `ask_user` question.
    Selected(Vec<String>),
    /// One answer per question of a form, each with its note.
    Form(Vec<(Self, Option<String>)>),
    Cancelled,
}

#[derive(Debug, thiserror::Error)]
pub enum AnswerError {
    #[error("the agent is not waiting for this answer")]
    NotPending,
    #[error("this answer does not fit the question")]
    Mismatch,
    /// Someone else has control of the computer, so only they can hand it back.
    #[error("{0} has control of this computer")]
    ControlTaken(String),
    #[error(transparent)]
    Rpc(#[from] RpcError),
}

/// A status change of one agent, for watchers of every agent.
#[derive(Debug, Clone)]
pub struct StatusChange {
    pub agent_id: String,
    pub status: AgentStatus,
}

/// An agent finished its work, with the conversation pi stored then.
#[derive(Debug, Clone)]
pub struct Settled {
    pub agent_id: String,
    /// The role and timestamp of the last message pi finished before it settled. Messages after it
    /// in `history` belong to the next run, which may have started before the history was read.
    pub last: Option<(String, i64)>,
    pub history: Arc<[Value]>,
}

/// What subscribers of an agent receive. Its conversation is a stream of its own
/// ([`Supervisor::chat_stream`]).
#[derive(Debug, Clone)]
pub enum AgentEvent {
    Status(AgentStatus),
}

#[derive(Clone)]
pub struct Supervisor {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Supervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Supervisor").finish_non_exhaustive()
    }
}

struct Inner {
    db: Db,
    runtime: Runtime,
    /// Where agents' secrets come from.
    secrets: Secrets,
    /// Woken when an agent changes its own schedules.
    scheduler: Scheduler,
    /// Answers the computer tools of agents that have a computer.
    computers: Computers,
    /// Gives agents their connectors (MCP servers).
    connectors: Connectors,
    agents_dir: PathBuf,
    /// Each agent's memories, in its own file.
    memories: Memories,
    handles: Mutex<HashMap<String, Arc<Handle>>>,
    /// Conversation streams read from the database on start, each taken by its agent's handle.
    loaded: Mutex<HashMap<String, Log>>,
    /// Saves conversation streams.
    writer: Writer,
    changes: broadcast::Sender<StatusChange>,
    /// Every agent's latest status, for readers of a space's agents.
    statuses: Arc<StatusLog>,
    settled: broadcast::Sender<Settled>,
    /// Held while an agent's skill files or `mcp.json` are rewritten, so two writes never
    /// interleave.
    files: tokio::sync::Mutex<()>,
}

struct Handle {
    id: String,
    changes: broadcast::Sender<StatusChange>,
    statuses: Arc<StatusLog>,
    events: broadcast::Sender<AgentEvent>,
    status: Mutex<AgentStatus>,
    /// Turns pi events into AG-UI events. Its lock is held while they are appended to `stream`,
    /// so they keep their order.
    chat: Mutex<Chat>,
    /// The conversation as AG-UI events, for readers to follow from any offset.
    stream: Mutex<Log>,
    /// The position of the last saved event of `stream`, for readers waiting for more.
    head: watch::Sender<i64>,
    writer: Writer,
    process: Mutex<Option<Arc<PiProcess>>>,
    /// Its skills or connectors changed while pi was starting, possibly after pi read them:
    /// reload once ready.
    reload: AtomicBool,
    /// Questions Tuttofare itself asks a person ([`Supervisor::ask_person`]), by request id, with
    /// where the answer goes. Each is also in `status.pending_input` while it waits.
    questions: Mutex<HashMap<String, oneshot::Sender<Answer>>>,
    /// Set while an abort is under way: new questions are refused rather than asked, so none
    /// holds up the run that is stopping.
    questions_closed: AtomicBool,
    /// The supervising task. Held across start and stop so the two never interleave and two
    /// processes never share one session directory.
    run: tokio::sync::Mutex<Option<Run>>,
    /// Counts runs that ended (settled, or their process exited). A tool call that waits for a
    /// person reads it when pi asks, so it can tell that its run ended before it was registered.
    ended_runs: AtomicU64,
    /// Held while a run ends and while a call of the run in progress registers a request, so a
    /// request is either registered before the run ends (and withdrawn with it) or not at all.
    run_gate: Mutex<()>,
}

struct Run {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Handle {
    fn update(&self, change: impl FnOnce(&mut AgentStatus)) {
        let snapshot = {
            let mut status = lock(&self.status);
            let before = status.clone();
            change(&mut status);
            // Under the status lock, so the log ends with the latest status.
            if *status != before {
                self.statuses.status(&self.id, &status);
            }
            // Questions no longer pending (the process stopped, say) get no answer: their askers
            // see the sender dropped. Under the status lock, so it never drops a newer question.
            lock(&self.questions)
                .retain(|id, _| status.pending_input.iter().any(|request| &request.id == id));
            (*status != before).then(|| status.clone())
        };
        if let Some(status) = snapshot {
            let running = status.state == RunState::Running;
            publish(
                &self.changes,
                StatusChange {
                    agent_id: self.id.clone(),
                    status: status.clone(),
                },
            );
            publish(&self.events, AgentEvent::Status(status));
            if !running {
                self.emit(Chat::stopped);
            }
        }
    }

    /// Runs `step` on the conversation and appends the AG-UI events it returns to its stream.
    #[expect(
        clippy::significant_drop_tightening,
        reason = "the chat lock keeps the events of concurrent steps in order"
    )]
    fn emit(&self, step: impl FnOnce(&mut Chat) -> Vec<ag_ui::Event>) {
        let mut chat = lock(&self.chat);
        let events = step(&mut chat);
        let mut catch_up = chat.take_catch_up();
        for event in &events {
            let catch_up = matches!(event, ag_ui::Event::MessagesSnapshot(_))
                .then(|| catch_up.take().unwrap_or_default());
            self.append(event, catch_up.as_deref());
        }
    }

    fn append(&self, event: &ag_ui::Event, catch_up: Option<&[ag_ui::Event]>) {
        let catch_up: Option<Vec<Arc<str>>> =
            catch_up.map(|events| events.iter().map(stream::json).collect());
        record(
            &self.writer,
            &self.id,
            &mut lock(&self.stream),
            &stream::json(event),
            catch_up,
        );
    }

    /// The events up to `seq` are saved: readers see them now.
    fn saved_up_to(&self, seq: i64) {
        let saved = {
            let mut stream = lock(&self.stream);
            stream.saved_up_to(seq);
            stream.saved()
        };
        self.head.send_replace(saved);
    }

    fn drop_input(&self, request_id: &str) {
        self.update(|status| {
            status
                .pending_input
                .retain(|request| request.id != request_id);
        });
        self.emit(|chat| {
            chat.resolved(request_id);
            Vec::new()
        });
    }

    /// pi settled: `history` is the conversation it stored, when it could be read.
    fn settle(&self, history: Option<&[Value]>) {
        self.update(|status| {
            status.busy = false;
            status.settled_at = Some(now_millis());
            // A settled run waits for nothing, so the dialogs pi opened are gone. Tuttofare's own
            // questions stay: one can be asked while this settle is on its way (the settle waits
            // for pi's history), and its asker still waits for the answer.
            let own = lock(&self.questions);
            status
                .pending_input
                .retain(|request| own.contains_key(&request.id));
        });
        self.emit(|chat| {
            let mut out = chat.settle(history);
            // Ask again what is open now, read under the chat lock: a question asked or answered
            // since the update above has either reached the chat already (and is asked again
            // here) or reaches it after this, as `ask` and `resolve_own` change the status and
            // their askers before they tell the chat.
            let open: Vec<InputRequest> = {
                let status = lock(&self.status);
                let own = lock(&self.questions);
                status
                    .pending_input
                    .iter()
                    .filter(|request| own.contains_key(&request.id))
                    .cloned()
                    .collect()
            };
            for request in &open {
                out.extend(chat.ask(request));
            }
            out
        });
    }

    fn forward(self: &Arc<Self>, event: &Value) {
        match event.get("type").and_then(Value::as_str) {
            Some("agent_start") => self.update(|status| status.busy = true),
            Some("extension_ui_request") => {
                if let Some(request) = InputRequest::from_pi(event) {
                    if let Some(expires_at) = request.expires_at {
                        // pi answers by itself at the deadline and tells nobody.
                        let handle = Arc::downgrade(self);
                        let id = request.id.clone();
                        let wait = u64::try_from(expires_at - now_millis()).unwrap_or(0);
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(wait)).await;
                            if let Some(handle) = handle.upgrade() {
                                handle.update(|status| status.pending_input.retain(|r| r.id != id));
                                handle.emit(|chat| {
                                    chat.resolved(&id);
                                    Vec::new()
                                });
                            }
                        });
                    }
                    self.update(|status| status.pending_input.push(request.clone()));
                    self.emit(|chat| chat.ask(&request));
                }
                return;
            }
            _ => {}
        }
        self.emit(|chat| chat.event(event));
    }
}

impl Supervisor {
    /// # Errors
    ///
    /// When `agents_dir` cannot be made absolute.
    pub fn new(
        db: Db,
        runtime: Runtime,
        secrets: Secrets,
        scheduler: Scheduler,
        computers: Computers,
        connectors: Connectors,
        agents_dir: &Path,
    ) -> std::io::Result<Self> {
        // pi resolves HOME and --session-dir from its own working directory, so they must be
        // absolute.
        let agents_dir = std::path::absolute(agents_dir)?;
        let changes = computers.controls().subscribe();
        let (writer, saved) = Writer::spawn(db.clone());
        let supervisor = Self {
            inner: Arc::new(Inner {
                db,
                runtime,
                secrets,
                scheduler,
                computers,
                connectors,
                memories: Memories::new(agents_dir.clone()),
                agents_dir,
                handles: Mutex::default(),
                loaded: Mutex::default(),
                writer,
                changes: broadcast::channel(EVENT_BUFFER).0,
                statuses: Arc::new(StatusLog::new(now_millis())),
                settled: broadcast::channel(EVENT_BUFFER).0,
                files: tokio::sync::Mutex::default(),
            }),
        };
        tokio::spawn(follow_control(Arc::downgrade(&supervisor.inner), changes));
        tokio::spawn(follow_saved(Arc::downgrade(&supervisor.inner), saved));
        Ok(supervisor)
    }

    /// Every agent's settles from now on, when pi's history could be read.
    #[must_use]
    pub fn watch_settled(&self) -> broadcast::Receiver<Settled> {
        self.inner.settled.subscribe()
    }

    /// Every agent's latest status, as a stream.
    #[must_use]
    pub fn statuses(&self) -> &StatusLog {
        &self.inner.statuses
    }

    /// Tells readers of every agent's status about a new agent, which may not change status until
    /// it starts.
    pub fn announce(&self, id: &str) {
        let handle = self.handle(id);
        // Under the status lock, as changes are recorded: a start racing this does not record its
        // status before this one, older, is.
        let status = lock(&handle.status);
        self.inner.statuses.status(id, &status);
    }

    /// Status changes of every agent from now on.
    #[must_use]
    pub fn watch_all(&self) -> broadcast::Receiver<StatusChange> {
        self.inner.changes.subscribe()
    }

    /// Answers a question the agent is waiting on.
    ///
    /// # Errors
    ///
    /// When the agent is not waiting for `request_id`, the answer does not fit the question, or
    /// pi is not running to take it.
    pub fn answer(
        &self,
        id: &str,
        request_id: &str,
        answer: InputAnswer,
        note: Option<String>,
        fields: BTreeMap<String, String>,
        by: &User,
    ) -> Result<(), AnswerError> {
        let handle = lock(&self.inner.handles)
            .get(id)
            .cloned()
            .ok_or(AnswerError::NotPending)?;
        if lock(&handle.questions).contains_key(request_id) {
            if note.is_some() {
                return Err(AnswerError::Mismatch);
            }
            return answer_own(&handle, request_id, answer, fields);
        }
        if !fields.is_empty() {
            return Err(AnswerError::Mismatch);
        }
        let request = lock(&handle.status)
            .pending_input
            .iter()
            .find(|request| request.id == request_id)
            .cloned()
            .ok_or(AnswerError::NotPending)?;
        let (key, value) = match (request.ask, answer) {
            (_, InputAnswer::Cancelled)
                if note.is_none() && request.kind != InputKind::Takeover =>
            {
                ("cancelled", Value::Bool(true))
            }
            (_, InputAnswer::Form(answers))
                if request.kind == InputKind::Form && note.is_none() =>
            {
                (
                    "value",
                    Value::String(ask::form_reply(&request.questions, answers)?),
                )
            }
            (_, InputAnswer::Form(_)) | (None, _) if request.kind == InputKind::Form => {
                return Err(AnswerError::Mismatch);
            }
            (Some(kind), answer) => (
                "value",
                Value::String(ask::reply(&request, kind, answer, note)?),
            ),
            (None, _) if note.is_some() => return Err(AnswerError::Mismatch),
            (None, answer) if request.kind == InputKind::Takeover => {
                return self.answer_takeover(&handle, request_id, answer, by);
            }
            (None, InputAnswer::Confirmed(confirmed)) if request.kind == InputKind::Confirm => {
                ("confirmed", Value::Bool(confirmed))
            }
            (None, InputAnswer::Value(value)) if request.kind != InputKind::Confirm => {
                ("value", Value::String(value))
            }
            (None, _) => return Err(AnswerError::Mismatch),
        };
        let process = lock(&handle.process).clone().ok_or(RpcError::Closed)?;
        let response = serde_json::Map::from_iter([(key.to_owned(), value)]);
        process.answer_dialog(request_id, response)?;
        handle.update(|status| {
            status
                .pending_input
                .retain(|request| request.id != request_id);
        });
        handle.emit(|chat| {
            chat.resolved(request_id);
            Vec::new()
        });
        Ok(())
    }

    /// Whether only an owner of the agent's space may answer `request_id` with an option.
    #[must_use]
    pub fn owners_only(&self, id: &str, request_id: &str) -> bool {
        lock(&self.inner.handles).get(id).is_some_and(|handle| {
            lock(&handle.status)
                .pending_input
                .iter()
                .any(|request| request.id == request_id && request.owners_only)
        })
    }

    /// Asks a person to pick one of `options` in the agent's conversation, as a question that
    /// Tuttofare answers rather than pi. Waits until someone answers; `None` when the question
    /// went away unanswered, such as when the agent stopped or the person dismissed it.
    pub async fn ask_person(
        &self,
        id: &str,
        title: String,
        message: Option<String>,
        options: &[&str],
    ) -> Option<String> {
        let question = Question {
            title,
            message,
            options: options.iter().map(|&option| option.to_owned()).collect(),
            ..Question::default()
        };
        self.ask(id, question).await.map(|answer| answer.choice)
    }

    /// Asks `question` in the agent's conversation, like [`Self::ask_person`], and returns the
    /// option picked with the fields filled in.
    pub async fn ask(&self, id: &str, question: Question) -> Option<Answer> {
        let handle = self.handle(id);
        let request = InputRequest {
            kind: InputKind::Select,
            title: question.title,
            message: question.message,
            options: question.options,
            fields: question.fields,
            owners_only: question.owners_only,
            sign_in_connector_id: question.sign_in_connector_id,
            ..InputRequest::new(format!("tuttofare-{}", uuid::Uuid::now_v7()))
        };
        let (answer, answered) = oneshot::channel();
        let mut asked = false;
        // The question and where its answer goes appear together, under the status lock.
        handle.update(|status| {
            if handle.questions_closed.load(Ordering::SeqCst) {
                return;
            }
            lock(&handle.questions).insert(request.id.clone(), answer);
            status.pending_input.push(request.clone());
            asked = true;
        });
        if !asked {
            return None;
        }
        handle.emit(|chat| chat.ask(&request));
        answered.await.ok()
    }

    /// Answers every question waiting for a sign-in to `connector_id` with [`SIGNED_IN`].
    pub fn signed_in(&self, connector_id: &str) {
        let handles: Vec<Arc<Handle>> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            let waiting: Vec<String> = lock(&handle.status)
                .pending_input
                .iter()
                .filter(|request| request.sign_in_connector_id.as_deref() == Some(connector_id))
                .map(|request| request.id.clone())
                .collect();
            for request_id in waiting {
                resolve_own(
                    &handle,
                    &request_id,
                    Some(Answer {
                        choice: SIGNED_IN.to_owned(),
                        fields: BTreeMap::new(),
                    }),
                );
            }
        }
    }

    /// Aborts the agent's current work. Tuttofare's own questions ([`Self::ask_person`]) are
    /// withdrawn first, and refused until the abort is done: pi waits for the tool calls behind
    /// them, so it could not stop while one is open. Their askers get no answer, a denial.
    ///
    /// # Errors
    ///
    /// When pi does not take the abort.
    pub async fn abort(&self, id: &str, pi: &PiProcess) -> Result<Value, RpcError> {
        let handle = self.handle(id);
        let mut withdrawn = Vec::new();
        handle.update(|status| {
            handle.questions_closed.store(true, Ordering::SeqCst);
            withdrawn.extend(lock(&handle.questions).keys().cloned());
            status
                .pending_input
                .retain(|request| !withdrawn.contains(&request.id));
        });
        handle.emit(|chat| {
            for request_id in &withdrawn {
                chat.resolved(request_id);
            }
            Vec::new()
        });
        let aborted = pi.request(json!({"type": "abort"})).await;
        handle.questions_closed.store(false, Ordering::SeqCst);
        aborted
    }

    /// Answers a `request_takeover`: a value hands the computer back with it as a note, a dismissal
    /// declines. Only agents a person made ask, so the computer is the agent's own.
    fn answer_takeover(
        &self,
        handle: &Handle,
        request_id: &str,
        answer: InputAnswer,
        by: &User,
    ) -> Result<(), AnswerError> {
        let controls = self.inner.computers.controls();
        let answered = match answer {
            InputAnswer::Confirmed(_) | InputAnswer::Selected(_) | InputAnswer::Form(_) => {
                return Err(AnswerError::Mismatch);
            }
            InputAnswer::Cancelled => controls.resolve(
                &handle.id,
                request_id,
                TakeoverOutcome::Declined {
                    by: by.name.clone(),
                },
            ),
            InputAnswer::Value(note) => {
                let note = Some(note.trim().to_owned()).filter(|note| !note.is_empty());
                controls
                    .finish(&handle.id, &handle.id, request_id, by, note)
                    .map_err(|taken| AnswerError::ControlTaken(taken.0.user_name))?
            }
        };
        if !answered {
            return Err(AnswerError::NotPending);
        }
        handle.drop_input(request_id);
        Ok(())
    }

    /// Shows `request` in the agent's `pending_input` and its conversation, for a tool call that
    /// waits for a person.
    pub(crate) fn push_input(&self, id: &str, request: &InputRequest) {
        let handle = self.handle(id);
        handle.update(|status| status.pending_input.push(request.clone()));
        handle.emit(|chat| chat.ask(request));
    }

    /// Runs `register` unless the agent's run `run` (its count of ended runs) has ended, holding off
    /// the end of the run meanwhile. `None` when it had ended.
    pub(crate) fn during_run<T>(
        &self,
        id: &str,
        run: u64,
        register: impl FnOnce() -> T,
    ) -> Option<T> {
        // An agent deleted meanwhile has no handle, and nothing to register for.
        let handle = lock(&self.inner.handles).get(id).cloned()?;
        let _gate = lock(&handle.run_gate);
        (handle.ended_runs.load(Ordering::SeqCst) == run).then(register)
    }

    /// Whether `model` (`provider/model`) takes images; see [`sees_images`].
    pub(crate) async fn sees_images(&self, model: &str) -> bool {
        sees_images(&self.inner.runtime, model).await
    }

    /// How many of the agent's runs have ended; see [`Handle::ended_runs`].
    #[must_use]
    pub fn ended_runs(&self, id: &str) -> u64 {
        self.handle(id).ended_runs.load(Ordering::SeqCst)
    }

    /// Whether the agent's run `run` (its count of ended runs) is over. An agent deleted meanwhile
    /// has no handle any more, and all its runs are over.
    pub(crate) fn run_over(&self, id: &str, run: u64) -> bool {
        lock(&self.inner.handles)
            .get(id)
            .is_none_or(|handle| handle.ended_runs.load(Ordering::SeqCst) != run)
    }

    /// The request `request_id` waits no more.
    /// Shows the agent's draft of a skill to people, replacing an earlier draft of the same name.
    pub(crate) fn add_skill_draft(&self, id: &str, draft: SkillDraft) {
        self.handle(id).update(|status| {
            status.skill_drafts.retain(|other| other.name != draft.name);
            status.skill_drafts.push(draft);
            let extra = status.skill_drafts.len().saturating_sub(MAX_SKILL_DRAFTS);
            status.skill_drafts.drain(..extra);
        });
    }

    /// Removes the agent's draft `draft_id` and returns it, if it is still there.
    pub(crate) fn take_skill_draft(&self, id: &str, draft_id: &str) -> Option<SkillDraft> {
        let handle = lock(&self.inner.handles).get(id).cloned()?;
        let mut taken = None;
        handle.update(|status| {
            if let Some(index) = status
                .skill_drafts
                .iter()
                .position(|draft| draft.id == draft_id)
            {
                taken = Some(status.skill_drafts.remove(index));
            }
        });
        taken
    }

    /// Puts back a draft taken with [`Self::take_skill_draft`] that could not be saved, in its place
    /// by age, unless a newer draft of the same name replaced it meanwhile.
    pub(crate) fn restore_skill_draft(&self, id: &str, draft: SkillDraft) {
        self.handle(id).update(|status| {
            if status
                .skill_drafts
                .iter()
                .any(|other| other.name == draft.name)
            {
                return;
            }
            let index = status
                .skill_drafts
                .iter()
                .position(|other| other.created_at > draft.created_at)
                .unwrap_or(status.skill_drafts.len());
            status.skill_drafts.insert(index, draft);
            // Another may have taken its place meanwhile: the oldest beyond the cap go.
            let extra = status.skill_drafts.len().saturating_sub(MAX_SKILL_DRAFTS);
            status.skill_drafts.drain(..extra);
        });
    }

    /// Removes the agent's draft `draft_id`. False when it was not there.
    pub(crate) fn drop_skill_draft(&self, id: &str, draft_id: &str) -> bool {
        let Some(handle) = lock(&self.inner.handles).get(id).cloned() else {
            return false;
        };
        let mut dropped = false;
        handle.update(|status| {
            let before = status.skill_drafts.len();
            status.skill_drafts.retain(|draft| draft.id != draft_id);
            dropped = status.skill_drafts.len() != before;
        });
        dropped
    }

    pub(crate) fn drop_input(&self, id: &str, request_id: &str) {
        self.handle(id).drop_input(request_id);
    }

    /// A client is about to send as AG-UI run `run_id`, with its user message (id and text) if
    /// any. The run pi starts next takes that id.
    pub fn expect_run(&self, id: &str, run_id: &str, message: Option<(String, String)>) {
        self.handle(id).emit(|chat| {
            chat.expect(run_id.to_owned(), message);
            Vec::new()
        });
    }

    /// The send for `run_id` started no run: end the clients' wait for it.
    pub fn release_run(&self, id: &str, run_id: &str, message_id: Option<&str>) {
        self.handle(id)
            .emit(|chat| chat.release(run_id, message_id));
    }

    /// The answer resumed as `run_id` was refused: clients keep the questions still open.
    pub fn refuse_run(&self, id: &str, run_id: &str) {
        self.handle(id).emit(|chat| chat.refuse(run_id));
    }

    /// The agent's conversation as a stream of AG-UI events.
    #[must_use]
    pub fn chat_stream(&self, id: &str) -> ChatStream {
        ChatStream {
            handle: self.handle(id),
        }
    }

    /// Reads every agent's conversation stream from the database. Call once on start, before
    /// anything touches an agent.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn load_streams(&self) -> Result<(), sqlx::Error> {
        let logs = stream::load(&self.inner.db).await?;
        // Installed before the writer gets anything, under the lock the note that it saved them
        // waits for, so that note finds the log it is about.
        let mut loaded = lock(&self.inner.loaded);
        *loaded = logs;
        // Runs the last server left open (it crashed) end now: nothing else will.
        for (id, log) in loaded.iter_mut() {
            for run in log.abandoned() {
                let finished = ag_ui::Event::run_finished_success(id.as_str(), run);
                record(&self.inner.writer, id, log, &stream::json(&finished), None);
            }
        }
        drop(loaded);
        Ok(())
    }

    #[must_use]
    pub fn runtime(&self) -> &Runtime {
        &self.inner.runtime
    }

    #[must_use]
    pub fn secrets(&self) -> &Secrets {
        &self.inner.secrets
    }

    #[must_use]
    pub fn db(&self) -> &Db {
        &self.inner.db
    }

    #[must_use]
    pub fn scheduler(&self) -> &Scheduler {
        &self.inner.scheduler
    }

    #[must_use]
    pub fn computers(&self) -> &Computers {
        &self.inner.computers
    }

    #[must_use]
    pub fn connectors(&self) -> &Connectors {
        &self.inner.connectors
    }

    #[must_use]
    pub fn memories(&self) -> &Memories {
        &self.inner.memories
    }

    #[must_use]
    pub fn agent_dir(&self, id: &str) -> PathBuf {
        self.inner.agents_dir.join(id)
    }

    #[must_use]
    pub fn status(&self, id: &str) -> AgentStatus {
        lock(&self.inner.handles)
            .get(id)
            .map_or_default(|handle| lock(&handle.status).clone())
    }

    /// The current status and every event after it.
    #[must_use]
    pub fn subscribe(&self, id: &str) -> (AgentStatus, broadcast::Receiver<AgentEvent>) {
        let handle = self.handle(id);
        let events = handle.events.subscribe();
        let status = lock(&handle.status).clone();
        (status, events)
    }

    /// The running pi process, if there is one right now.
    #[must_use]
    pub fn process(&self, id: &str) -> Option<Arc<PiProcess>> {
        lock(&self.inner.handles)
            .get(id)
            .and_then(|handle| lock(&handle.process).clone())
    }

    /// The running pi process, waiting up to `timeout` for one that is starting or restarting.
    pub async fn wait_running(&self, id: &str, timeout: Duration) -> Option<Arc<PiProcess>> {
        // Subscribe before looking, so a start in between is not missed.
        let (_, mut events) = self.subscribe(id);
        if let Some(process) = self.process(id) {
            return Some(process);
        }
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                () = &mut deadline => return None,
                event = events.recv() => match event {
                    Ok(AgentEvent::Status(status)) if status.state == RunState::Running => {
                        if let Some(process) = self.process(id) {
                            return Some(process);
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => return None,
                    _ => {}
                },
            }
        }
    }

    /// Starts supervising the agent. Does nothing if it is already supervised.
    pub async fn start(&self, id: &str) {
        let handle = self.handle(id);
        let mut run = handle.run.lock().await;
        if run.as_ref().is_some_and(|run| !run.task.is_finished()) {
            return;
        }
        handle.update(|status| status.restarts = 0);
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(supervise(
            Arc::clone(&self.inner),
            id.to_owned(),
            Arc::clone(&handle),
            stopped,
        ));
        *run = Some(Run { stop, task });
    }

    /// Stops the agent's process and waits for it to exit.
    pub async fn stop(&self, id: &str) {
        // The process is going away; so is its way to the connectors.
        self.inner.connectors.revoke_agent(id);
        let Some(handle) = lock(&self.inner.handles).get(id).cloned() else {
            return;
        };
        let mut run = handle.run.lock().await;
        if let Some(run) = run.take() {
            // Fails only when the task already ended, which the wait below then finds.
            if run.stop.send(()).is_err() {
                tracing::debug!(agent = %id, "the supervising task had already ended");
            }
            if let Err(error) = run.task.await {
                tracing::error!(agent = %id, %error, "the supervising task failed");
            }
        }
    }

    /// Rewrites the skill files of each agent after its skills changed, and has those running
    /// read them again: at once when idle, else once their current work settles. Failures are
    /// logged; the next start writes the files anew.
    pub async fn refresh_skills(&self, ids: &[String]) {
        for id in ids {
            if let Err(error) = self.inner.write_skills(id).await {
                tracing::warn!(agent = %id, %error, "could not write the agent's skills");
                continue;
            }
            self.reload_later(id).await;
        }
    }

    /// Rewrites `mcp.json` of each agent after its connectors changed, and has those running
    /// connect again, as [`Self::refresh_skills`] does for skills. Nothing restarts, so a run in
    /// progress keeps going and the new set arrives once it settles.
    pub async fn refresh_connectors(&self, ids: &[String]) {
        for id in ids {
            if let Err(error) = self.inner.write_mcp(id).await {
                tracing::warn!(agent = %id, %error, "could not write the agent's connectors");
                continue;
            }
            self.reload_later(id).await;
        }
    }

    /// Has the agent's pi reload its resources: at once when idle, else once its current work
    /// settles (see [`skills::RELOAD_COMMAND`]).
    async fn reload_later(&self, id: &str) {
        let Some(handle) = lock(&self.inner.handles).get(id).cloned() else {
            // Never started: its next launch writes the files.
            return;
        };
        // Flag first, then look: a start under way that publishes its process meanwhile takes
        // the flag and reloads, so exactly one side sends the reload.
        handle.reload.store(true, Ordering::SeqCst);
        let process = lock(&handle.process).clone();
        if let Some(pi) = process
            && handle.reload.swap(false, Ordering::SeqCst)
        {
            reload(&pi, id).await;
        }
    }

    pub async fn restart(&self, id: &str) {
        self.stop(id).await;
        self.start(id).await;
    }

    /// Stops the deleted agent, ends its subscribers' streams, tells readers of the statuses of
    /// its space (`space_id`, when known) it is gone and deletes its files.
    ///
    /// # Errors
    ///
    /// When its files cannot be deleted.
    pub async fn forget(&self, id: &str, space_id: Option<&str>) -> std::io::Result<()> {
        self.stop(id).await;
        lock(&self.inner.handles).remove(id);
        self.inner.memories.close(id).await;
        if let Some(space_id) = space_id {
            self.inner.statuses.removed(id, space_id);
        }
        match tokio::fs::remove_dir_all(self.agent_dir(id)).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Starts every agent whose desired state is running. Called once at server start.
    ///
    /// # Errors
    ///
    /// When the agents cannot be read from the database.
    pub async fn resume_all(&self) -> Result<usize, ApiError> {
        let ids = super::running_ids(&self.inner.db).await?;
        crate::approvals::release_claims(&self.inner.db).await?;
        for id in &ids {
            self.start(id).await;
        }
        Ok(ids.len())
    }

    /// Stops every process without changing desired states, so they resume on the next start.
    pub async fn shutdown_all(&self) {
        let ids: Vec<String> = lock(&self.inner.handles).keys().cloned().collect();
        futures_util::future::join_all(ids.iter().map(|id| self.stop(id))).await;
        // Saves the runs the stops ended, so readers see them ended after a restart.
        if !self.inner.writer.flush(SHUTDOWN_GRACE).await {
            tracing::error!("could not save every conversation event before stopping");
        }
    }

    fn handle(&self, id: &str) -> Arc<Handle> {
        Arc::clone(
            lock(&self.inner.handles)
                .entry(id.to_owned())
                .or_insert_with(|| {
                    let log = lock(&self.inner.loaded).remove(id).unwrap_or_default();
                    let head = log.head();
                    let saved = log.saved();
                    Arc::new(Handle {
                        chat: Mutex::new(
                            Chat::new(id).with_ids_after(u64::try_from(head).unwrap_or_default()),
                        ),
                        stream: Mutex::new(log),
                        head: watch::Sender::new(saved),
                        writer: self.inner.writer.clone(),
                        id: id.to_owned(),
                        changes: self.inner.changes.clone(),
                        statuses: Arc::clone(&self.inner.statuses),
                        events: broadcast::channel(EVENT_BUFFER).0,
                        status: Mutex::new(AgentStatus {
                            control: self.inner.computers.controls().holder(id),
                            ..AgentStatus::default()
                        }),
                        process: Mutex::default(),
                        reload: AtomicBool::new(false),
                        questions: Mutex::default(),
                        questions_closed: AtomicBool::new(false),
                        run: tokio::sync::Mutex::default(),
                        ended_runs: AtomicU64::new(0),
                        run_gate: Mutex::new(()),
                    })
                }),
        )
    }
}

/// Marks the agent running once its process is up, and delivers in the background the decisions
/// on its requests it has not heard yet, such as those made while it was stopped or restarting.
/// `history` is the conversation the process (up since `up_at`) resumed, which tells which of
/// those queued in the process before it was read.
fn now_running(
    inner: &Arc<Inner>,
    handle: &Handle,
    id: &str,
    (up_at, history): (i64, Option<Vec<Value>>),
) {
    handle.update(|status| {
        status.state = RunState::Running;
        status.last_error = None;
    });
    let agents = Supervisor {
        inner: Arc::clone(inner),
    };
    let id = id.to_owned();
    tokio::spawn(async move {
        if let Err(error) =
            crate::approvals::confirm_queued(agents.db(), &id, up_at, history.as_deref()).await
        {
            tracing::warn!(agent = %id, %error, "could not confirm queued approval decisions");
        }
        crate::approvals::deliver_notices(&agents, &id).await;
    });
}

async fn supervise(
    inner: Arc<Inner>,
    id: String,
    handle: Arc<Handle>,
    mut stop: oneshot::Receiver<()>,
) {
    let stopped = |status: &mut AgentStatus| {
        status.state = RunState::Stopped;
        status.busy = false;
        status.pending_input.clear();
    };
    let mut backoff = MIN_BACKOFF;
    loop {
        handle.update(|status| {
            status.state = RunState::Starting;
            status.busy = false;
        });
        // This launch writes the current skills; only changes from here on need a reload.
        handle.reload.store(false, Ordering::SeqCst);
        let launched = tokio::select! {
            launched = inner.launch(&id) => launched,
            _ = &mut stop => {
                handle.update(stopped);
                return;
            }
        };
        match launched {
            // The agent was deleted.
            Ok(None) => {
                handle.update(stopped);
                return;
            }
            Ok(Some(pi)) => {
                let pi = Arc::new(pi);
                // Running means pi answers, not just that the process exists.
                let ready = tokio::select! {
                    ready = tokio::time::timeout(READY_TIMEOUT, pi.request(json!({"type": "get_state"}))) => ready,
                    _ = &mut stop => {
                        stop_pi(&pi, &id).await;
                        handle.update(stopped);
                        return;
                    }
                };
                if let Err(error) = flatten_ready(ready) {
                    stop_pi(&pi, &id).await;
                    let message = with_stderr(format!("pi did not start: {error}"), &pi);
                    tracing::warn!(agent = %id, "{message}");
                    handle.update(|status| {
                        status.state = RunState::Backoff;
                        status.last_error = Some(message);
                    });
                    if !sleep_or_stop(&mut backoff, &mut stop).await {
                        handle.update(stopped);
                        return;
                    }
                    continue;
                }
                let up_at = now_millis();
                *lock(&handle.process) = Some(Arc::clone(&pi));
                if handle.reload.swap(false, Ordering::SeqCst) {
                    reload(&pi, &id).await;
                }
                // Show watchers the conversation the fresh process resumed. Before the status
                // says running, so a client that waits for that and then connects gets one
                // snapshot (its own), not two.
                let resumed = history(&pi).await;
                if let Some(history) = &resumed {
                    handle.emit(|chat| vec![chat.snapshot(history)]);
                }
                now_running(&inner, &handle, &id, (up_at, resumed));
                let started = Instant::now();
                let stop_requested = watch(&inner, &handle, &pi, &mut stop).await;
                // Nobody waits for the takeovers this process asked for any more.
                end_run(&inner, &handle);
                *lock(&handle.process) = None;
                if stop_requested {
                    stop_pi(&pi, &id).await;
                    handle.update(stopped);
                    return;
                }
                let exit = match pi.shutdown(SHUTDOWN_GRACE).await {
                    Ok(status) => status.to_string(),
                    Err(error) => error.to_string(),
                };
                let message = with_stderr(format!("pi exited unexpectedly ({exit})"), &pi);
                tracing::warn!(agent = %id, "{message}");
                handle.update(|status| {
                    status.state = RunState::Backoff;
                    status.busy = false;
                    status.pending_input.clear();
                    status.last_error = Some(message);
                    status.restarts += 1;
                });
                after_crash(&inner, &id);
                if started.elapsed() >= STABLE_AFTER {
                    backoff = MIN_BACKOFF;
                }
            }
            Err(error) => {
                tracing::warn!(agent = %id, %error, "could not start agent");
                handle.update(|status| {
                    status.state = RunState::Backoff;
                    status.last_error = Some(error);
                });
            }
        }
        if !sleep_or_stop(&mut backoff, &mut stop).await {
            handle.update(stopped);
            return;
        }
    }
}

/// Why a launch failed, for the agent's status: the reason, not just the error's code.
fn launch_error(error: ApiError) -> String {
    match error {
        ApiError::Unavailable(_, detail) => detail,
        other => other.to_string(),
    }
}

/// Answers a question from [`Supervisor::ask`]: only one of its options counts, and only its
/// fields go with the first one.
fn answer_own(
    handle: &Handle,
    request_id: &str,
    answer: InputAnswer,
    mut fields: BTreeMap<String, String>,
) -> Result<(), AnswerError> {
    let (options, names) = lock(&handle.status)
        .pending_input
        .iter()
        .find(|request| request.id == request_id)
        .map_or_default(|request| {
            let names: Vec<String> = request.fields.iter().map(|f| f.name.clone()).collect();
            (request.options.clone(), names)
        });
    if fields.keys().any(|name| !names.contains(name)) {
        return Err(AnswerError::Mismatch);
    }
    let choice = match answer {
        InputAnswer::Value(value) if options.contains(&value) => Some(value),
        InputAnswer::Cancelled => None,
        InputAnswer::Value(_)
        | InputAnswer::Confirmed(_)
        | InputAnswer::Selected(_)
        | InputAnswer::Form(_) => {
            return Err(AnswerError::Mismatch);
        }
    };
    if choice.as_ref() != options.first() {
        fields.clear();
    }
    resolve_own(
        handle,
        request_id,
        choice.map(|choice| Answer { choice, fields }),
    );
    Ok(())
}

/// Ends one of Tuttofare's own questions, handing `answer` to whoever asked (none: dismissed).
fn resolve_own(handle: &Handle, request_id: &str, answer: Option<Answer>) {
    let asker = lock(&handle.questions).remove(request_id);
    if let (Some(asker), Some(answer)) = (asker, answer)
        && asker.send(answer).is_err()
    {
        tracing::debug!(request = %request_id, "nobody waits for this answer any more");
    }
    handle.update(|status| {
        status
            .pending_input
            .retain(|request| request.id != request_id);
    });
    handle.emit(|chat| {
        chat.resolved(request_id);
        Vec::new()
    });
}

/// Has pi read its skills and connectors again (see [`skills::RELOAD_COMMAND`]).
async fn reload(pi: &PiProcess, id: &str) {
    let reload = json!({"type": "prompt", "message": skills::RELOAD_COMMAND});
    if let Err(error) = pi.request(reload).await {
        tracing::warn!(agent = %id, %error, "could not reload the agent's resources");
    }
}

/// Stops pi after a stop request or a failed start, when its exit status tells nothing new.
async fn stop_pi(pi: &PiProcess, id: &str) {
    if let Err(error) = pi.shutdown(SHUTDOWN_GRACE).await {
        tracing::warn!(agent = %id, %error, "could not stop pi");
    }
}

/// Waits out the backoff and doubles it. False when a stop arrived first.
async fn sleep_or_stop(backoff: &mut Duration, stop: &mut oneshot::Receiver<()>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(*backoff) => {
            *backoff = (*backoff * 2).min(MAX_BACKOFF);
            true
        }
        _ = stop => false,
    }
}

fn flatten_ready(
    ready: Result<Result<Value, RpcError>, tokio::time::error::Elapsed>,
) -> Result<(), String> {
    match ready {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(format!("no answer within {}s", READY_TIMEOUT.as_secs())),
    }
}

/// Adds pi's last stderr lines, which usually say why it failed.
fn with_stderr(mut message: String, pi: &PiProcess) -> String {
    let tail = pi.stderr_tail();
    if !tail.is_empty() {
        message.push_str(":\n");
        message.push_str(&tail.join("\n"));
    }
    message
}

/// The conversation pi stored, oldest first. `None` when pi cannot answer.
pub async fn history(pi: &PiProcess) -> Option<Vec<Value>> {
    let mut data = pi.request(json!({"type": "get_messages"})).await.ok()?;
    match data.get_mut("messages").map(Value::take) {
        Some(Value::Array(messages)) => Some(messages),
        _ => None,
    }
}

/// Shows who controls each computer in its agent's status, for as long as the supervisor lives.
async fn follow_control(inner: Weak<Inner>, mut changes: broadcast::Receiver<ControlChange>) {
    loop {
        let change = match changes.recv().await {
            Ok(change) => change,
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(
                    missed,
                    "computer control changes lagged; reading every holder again"
                );
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                let handles: Vec<Arc<Handle>> = lock(&inner.handles).values().cloned().collect();
                for handle in handles {
                    let control = inner.computers.controls().holder(&handle.id);
                    handle.update(|status| status.control = control);
                }
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let agents = Supervisor { inner };
        // Read again: a later change may already be queued, and the last one wins.
        let control = agents.computers().controls().holder(&change.agent_id);
        agents
            .handle(&change.agent_id)
            .update(|status| status.control = control);
    }
}

/// Counts the queued approval decision in `message`, a user message pi just took in, as delivered:
/// now, before a compaction can drop it from the history.
fn confirm_read_later(inner: &Arc<Inner>, id: &str, message: &Value) {
    if !message.to_string().contains("[approval ") {
        return;
    }
    let (db, id, message) = (inner.db.clone(), id.to_owned(), message.clone());
    tokio::spawn(async move {
        if let Err(error) = crate::approvals::confirm_read(&db, &id, &[message]).await {
            tracing::warn!(agent = %id, %error, "could not confirm a read approval decision");
        }
    });
}

/// What follows a settled run, with the conversation then: queued approval decisions it read count
/// as delivered, and a sub-agent reports its work.
async fn after_settle(agents: Supervisor, id: String, at: i64, history: Option<Vec<Value>>) {
    if let Some(history) = &history
        && let Err(error) = crate::approvals::confirm_read(agents.db(), &id, history).await
    {
        tracing::warn!(agent = %id, %error, "could not confirm read approval decisions");
    }
    subagents::settled(agents, id, at, history).await;
}

/// What follows pi exiting on its own: a sub-agent on a separate computer fails instead of
/// resuming, so its computer does not outlive the work.
fn after_crash(inner: &Arc<Inner>, id: &str) {
    let agents = Supervisor {
        inner: Arc::clone(inner),
    };
    tokio::spawn(subagents::crashed(agents, id.to_owned()));
}

/// Forwards events until pi exits (false) or a stop is requested (true).
async fn watch(
    inner: &Arc<Inner>,
    handle: &Arc<Handle>,
    pi: &Arc<PiProcess>,
    stop: &mut oneshot::Receiver<()>,
) -> bool {
    let mut events = pi.subscribe();
    let mut last_message: Option<(String, i64)> = None;
    loop {
        tokio::select! {
            _ = &mut *stop => return true,
            event = events.recv() => match event {
                Ok(event) if event.kind() == "agent_settled" => {
                    // Before anything waits: work given after this belongs to the next run.
                    let settled_at = now_millis();
                    // A settled run waits for nothing, so its takeovers are withdrawn (an abort).
                    end_run(inner, handle);
                    let history = history(pi).await;
                    handle.settle(history.as_deref());
                    if let Some(history) = &history {
                        let settled = Settled {
                            agent_id: handle.id.clone(),
                            last: last_message.clone(),
                            history: history.as_slice().into(),
                        };
                        if inner.settled.send(settled).is_err() {
                            tracing::trace!("nobody watches settles");
                        }
                    }
                    let agents = Supervisor { inner: Arc::clone(inner) };
                    tokio::spawn(after_settle(agents, handle.id.clone(), settled_at, history));
                }
                Ok(event) => {
                    if event.kind() == "message_end" {
                        let message = event.0.get("message");
                        let role = message.and_then(|m| m.get("role")).and_then(Value::as_str);
                        let stamp = message.and_then(|m| m.get("timestamp")).and_then(Value::as_i64);
                        if let (Some(role), Some(stamp)) = (role, stamp) {
                            last_message = Some((role.to_owned(), stamp));
                        }
                        if role == Some("user") && let Some(message) = message {
                            confirm_read_later(inner, &handle.id, message);
                        }
                    }
                    match ToolCall::from_pi(&event.0) {
                        Some(call) => run_tool(inner, &handle.id, pi, call),
                        None => handle.forward(&event.0),
                    }
                }
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "agent events lagged");
                }
                Err(broadcast::error::RecvError::Closed) => return false,
            },
            () = pi.exited() => {
                while let Ok(event) = events.try_recv() {
                    if event.kind() == "agent_settled" {
                        handle.settle(None);
                    } else if ToolCall::from_pi(&event.0).is_none() {
                        handle.forward(&event.0);
                    }
                }
                return false;
            }
        }
    }
}

/// The thinking levels pi takes after a model, as in `anthropic/claude-sonnet-5-5:high`.
const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Whether `model` (`provider/model`) takes images, as pi's catalog says. Models pi does not list,
/// such as those of OpenAI-compatible endpoints, count as text only.
async fn sees_images(runtime: &Runtime, model: &str) -> bool {
    let Some((provider, id)) = model.split_once('/') else {
        return false;
    };
    // A thinking level (`:high`) is not part of the id. Other colons are (`llama3:8b`).
    let id = id
        .rsplit_once(':')
        .filter(|(_, level)| THINKING_LEVELS.contains(level))
        .map_or(id, |(id, _)| id);
    match runtime.catalog().await {
        Ok(catalog) => catalog
            .iter()
            .any(|entry| entry.provider == provider && entry.id == id && entry.images),
        Err(error) => {
            tracing::debug!(%error, "could not read pi's model catalog");
            false
        }
    }
}

/// A run of the agent ended: count it first, then withdraw its takeover requests. A request
/// registered after the withdrawal sees the new count and withdraws itself.
fn end_run(inner: &Inner, handle: &Handle) {
    let _gate = lock(&handle.run_gate);
    handle.ended_runs.fetch_add(1, Ordering::SeqCst);
    inner.computers.controls().cancel_agent(&handle.id);
}

/// Answers one of the agent's own tool calls (see [`tools`]) without blocking its event stream.
fn run_tool(inner: &Arc<Inner>, agent_id: &str, pi: &Arc<PiProcess>, call: ToolCall) {
    let agents = Supervisor {
        inner: Arc::clone(inner),
    };
    // Read now, in event order: the call belongs to the run in progress.
    let run = agents.ended_runs(agent_id);
    let (agent_id, pi) = (agent_id.to_owned(), Arc::clone(pi));
    tokio::spawn(async move {
        let answer =
            tools::run_call_in(&agents, &agent_id, &call.request_id, &call.payload, run).await;
        let mut response = serde_json::Map::new();
        response.insert("value".into(), Value::String(answer.to_string()));
        if let Err(error) = pi.answer_dialog(&call.request_id, response) {
            tracing::debug!(agent = %agent_id, %error, "could not answer a tool call");
        }
    });
}

impl Inner {
    /// Starts pi for the agent with its current configuration and secrets. `None` when the agent
    /// no longer exists.
    async fn launch(&self, id: &str) -> Result<Option<PiProcess>, String> {
        let Some(agent) = super::get(&self.db, id).await.map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        // Without its secrets, or its endpoint's key, the agent does not start: it waits and
        // tries again.
        let mut env = self
            .secrets
            .environment(&agent.space_id)
            .await
            .map_err(launch_error)?;
        let (models_json, provider_env) =
            crate::providers::agent_config(&self.db, &agent.space_id, &agent.model, &env)
                .await
                .map_err(launch_error)?;
        env.extend(provider_env);
        // Always, so connectors added while it runs need no restart.
        env.push((
            crate::connectors::TOKEN_ENV_VAR.to_owned(),
            self.connectors.issue_agent_token(id),
        ));
        // The screen tools leave out those that need images for models that cannot see them.
        let images = sees_images(&self.runtime, &agent.model).await;
        env.push((
            "TUTTOFARE_SCREEN_IMAGES".to_owned(),
            if images { "1" } else { "0" }.to_owned(),
        ));
        let place = subagents::place(&self.db, &agent)
            .await
            .map_err(|e| e.to_string())?;
        let dir = self.agents_dir.join(id);
        let home = dir.join("home");
        // A sub-agent works in the directory of the agent at the top of its tree, unless it runs
        // on a separate computer.
        let workdir = self.agents_dir.join(&place.home_id).join("work");
        let io = |error: std::io::Error| format!("could not prepare {}: {error}", dir.display());
        tokio::fs::create_dir_all(&workdir).await.map_err(io)?;
        tokio::fs::create_dir_all(&home).await.map_err(io)?;
        // Tuttofare owns this file: the space's OpenAI-compatible endpoints and built-in provider
        // base URLs.
        let pi_dir = home.join(".pi").join("agent");
        let models_file = pi_dir.join("models.json");
        let extensions = pi_dir.join("extensions");
        tokio::fs::create_dir_all(&extensions).await.map_err(io)?;
        self.write_extensions(&extensions, &agent, &place).await?;
        self.write_skills(id).await?;
        match models_json {
            Some(models) => {
                tokio::fs::create_dir_all(&pi_dir).await.map_err(io)?;
                let text = serde_json::to_vec_pretty(&models)
                    .map_err(|error| format!("could not encode models.json: {error}"))?;
                tokio::fs::write(&models_file, text).await.map_err(io)?;
            }
            None => remove_stale(&models_file).await,
        }
        self.write_mcp(id).await?;

        let system = self.system_prompt(&agent).await?;
        let mut args = vec![
            // Resume the latest conversation in the session directory, or start one.
            "--continue".to_owned(),
            // The working directory is the agent's own; trust its AGENTS.md and settings.
            "--approve".to_owned(),
            "--model".to_owned(),
            agent.model,
        ];
        // A sub-agent on a separate computer works only there: pi's own file and shell tools
        // would act on this server, beside its parent's files.
        let separate = agent
            .subtask
            .as_ref()
            .is_some_and(|subtask| subtask.computer == super::SubagentComputer::Separate);
        if separate {
            args.push("--no-builtin-tools".to_owned());
        }
        // A file, so instructions that happen to look like a path are never read as one.
        let instructions = home.join("instructions.md");
        if system.is_empty() {
            remove_stale(&instructions).await;
        } else {
            tokio::fs::write(&instructions, &system).await.map_err(io)?;
            args.push("--append-system-prompt".to_owned());
            args.push(instructions.display().to_string());
        }

        self.runtime
            .spawn(SpawnOptions {
                name: id.to_owned(),
                workdir,
                home,
                session_dir: Some(dir.join("sessions")),
                args,
                env,
            })
            .await
            .map(Some)
            .map_err(|e| e.to_string())
    }

    /// Writes the pi extensions Tuttofare owns. Each is written only for the agents that get its
    /// tools: `ask_user` (behind `pending_input`) for every agent, the self-management tools for
    /// agents a person made, the sub-agent tools for agents that may have sub-agents,
    /// `message_parent` for sub-agents, the computer tools for trees
    /// with a computer, and `propose_skill` for agents a person can teach on their screen.
    async fn write_extensions(
        &self,
        dir: &Path,
        agent: &super::AgentRecord,
        place: &subagents::Place,
    ) -> Result<(), String> {
        let top_level = !place.is_subagent();
        let has_computer = self
            .computers
            .has(&place.home_id)
            .await
            .map_err(|e| e.to_string())?;
        let has_screen = has_computer
            && self
                .computers
                .has_screen(&place.home_id)
                .await
                .map_err(|e| e.to_string())?;
        let has_screen_tools = has_computer
            && self
                .computers
                .has_screen_tools(&place.home_id)
                .await
                .map_err(|e| e.to_string())?;
        let teachable =
            top_level && has_screen_tools && sees_images(&self.runtime, &agent.model).await;
        let owned = [
            ("tuttofare-ask-user.ts", ASK_USER_EXTENSION, true),
            ("tuttofare-tools.ts", tools::EXTENSION, top_level),
            (
                "tuttofare-subagents.ts",
                subagents::PARENT_EXTENSION,
                place.can_spawn() && agent.max_subagents > 0,
            ),
            (
                "tuttofare-parent.ts",
                subagents::CHILD_EXTENSION,
                !top_level,
            ),
            ("tuttofare-computer.ts", computers::EXTENSION, has_computer),
            ("tuttofare-skills.ts", skills::EXTENSION, true),
            (
                "tuttofare-screen.ts",
                computers::SCREEN_EXTENSION,
                has_screen_tools,
            ),
            (
                "tuttofare-takeover.ts",
                computers::TAKEOVER_EXTENSION,
                top_level && has_screen,
            ),
            ("tuttofare-teach.ts", computers::TEACH_EXTENSION, teachable),
        ];
        for (file, source, wanted) in owned {
            let path = dir.join(file);
            if wanted {
                tokio::fs::write(&path, source)
                    .await
                    .map_err(|error| format!("could not write {}: {error}", path.display()))?;
            } else {
                remove_stale(&path).await;
            }
        }
        Ok(())
    }

    /// Writes the agent's connectors to `~/.pi/agent/mcp.json`, which Tuttofare owns: each one
    /// reached through Tuttofare.
    async fn write_mcp(&self, id: &str) -> Result<(), String> {
        let _writing = self.files.lock().await;
        let mcp = self
            .connectors
            .mcp_config(id)
            .await
            .map_err(|e| e.to_string())?;
        let file = self.agents_dir.join(id).join("home/.pi/agent/mcp.json");
        let Some(mcp) = mcp else {
            remove_stale(&file).await;
            return Ok(());
        };
        let text = serde_json::to_vec_pretty(&mcp)
            .map_err(|error| format!("could not encode mcp.json: {error}"))?;
        // A temporary file renamed into place, so pi never reads half of it.
        let partial = file.with_extension("json.partial");
        let io = |error: std::io::Error| format!("could not write {}: {error}", file.display());
        if let Some(dir) = file.parent() {
            tokio::fs::create_dir_all(dir).await.map_err(io)?;
        }
        tokio::fs::write(&partial, text).await.map_err(io)?;
        tokio::fs::rename(&partial, &file).await.map_err(io)
    }

    /// Writes the agent's skills to `~/.pi/agent/skills`, which Tuttofare owns.
    async fn write_skills(&self, id: &str) -> Result<(), String> {
        let _writing = self.files.lock().await;
        let list = skills::for_agent(&self.db, id)
            .await
            .map_err(|e| e.to_string())?;
        let dir = self.agents_dir.join(id).join("home/.pi/agent/skills");
        skills::write_dir(&dir, &list)
            .await
            .map_err(|error| format!("could not write {}: {error}", dir.display()))
    }

    /// The agent's instructions, for a sub-agent what it is and what for, and for other agents
    /// their memories.
    async fn system_prompt(&self, agent: &super::AgentRecord) -> Result<String, String> {
        let mut system = agent.instructions.clone();
        if let Some(subtask) = &agent.subtask
            && let Some(parent) = super::get(&self.db, &subtask.parent_id)
                .await
                .map_err(|e| e.to_string())?
        {
            if !system.is_empty() {
                system.push_str("\n\n");
            }
            system.push_str(&subagents::instructions(
                &parent,
                &subtask.task,
                subtask.computer,
            ));
        }
        // Only agents a person made have the memory tools.
        if agent.subtask.is_none() {
            match self.memories.prompt(&agent.id).await {
                Ok(memories) => {
                    if !system.is_empty() {
                        system.push_str("\n\n");
                    }
                    system.push_str(&memories);
                }
                // The agent still works without them, and `recall` reports the problem.
                Err(error) => tracing::warn!(agent = %agent.id, %error, "could not read memories"),
            }
        }
        Ok(system)
    }
}

/// Makes what the writer saved visible to readers, until the supervisor goes away.
async fn follow_saved(inner: Weak<Inner>, mut saved: mpsc::UnboundedReceiver<Vec<(String, i64)>>) {
    while let Some(batch) = saved.recv().await {
        let Some(inner) = inner.upgrade() else {
            return;
        };
        for (id, seq) in batch {
            // Under the handles lock, so a handle taking its log from `loaded` cannot miss it.
            let handles = lock(&inner.handles);
            if let Some(handle) = handles.get(&id) {
                handle.saved_up_to(seq);
            } else if let Some(log) = lock(&inner.loaded).get_mut(&id) {
                log.saved_up_to(seq);
            }
        }
    }
}

/// Appends `event` to an agent's `log` and has `writer` save it. Its position.
fn record(
    writer: &Writer,
    agent_id: &str,
    log: &mut Log,
    event: &Arc<str>,
    catch_up: Option<Vec<Arc<str>>>,
) -> i64 {
    let saved_catch_up = catch_up.as_deref().map(stream::json_array);
    let seq = log.append(Arc::clone(event), catch_up);
    writer.append(Append {
        agent_id: agent_id.to_owned(),
        seq,
        event: Arc::clone(event),
        catch_up: saved_catch_up,
    });
    seq
}

/// An agent's conversation as a stream of AG-UI events (see [`super::stream`]).
pub struct ChatStream {
    handle: Arc<Handle>,
}

impl std::fmt::Debug for ChatStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatStream")
            .field("agent", &self.handle.id)
            .finish_non_exhaustive()
    }
}

impl stream::Source for ChatStream {
    /// The events after `from`, up to the end of the stream.
    fn read(&self, from: Offset) -> impl Future<Output = Result<Read, ApiError>> + Send {
        std::future::ready(lock(&self.handle.stream).read(from).map_err(stream::gone))
    }

    /// Waits until the stream has events past `after`, or until `deadline`. Whether it has.
    async fn wait_past(&self, after: i64, deadline: tokio::time::Instant) -> bool {
        let mut head = self.handle.head.subscribe();
        matches!(
            tokio::time::timeout_at(deadline, head.wait_for(|head| *head > after)).await,
            Ok(Ok(_))
        )
    }

    fn offset(&self, seq: i64) -> String {
        stream::offset(seq)
    }
}

/// Sends to an agent's subscribers. With none there is nobody to tell, so that is not an error.
fn publish<T>(sender: &broadcast::Sender<T>, value: T) {
    if sender.send(value).is_err() {
        tracing::trace!("no subscribers");
    }
}

/// Removes a file Tuttofare wrote for an earlier launch, if there is one.
async fn remove_stale(path: &Path) {
    if let Err(error) = tokio::fs::remove_file(path).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %error, "could not remove a stale file");
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
