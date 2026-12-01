//! Turns an agent's pi events into [AG-UI](https://docs.ag-ui.com) events, the stream clients read.
//! Events are built with the `ag-ui` crate's types, so they follow the AG-UI 1.0 schema.
//!
//! pi runs are not only started by a client: triggers start them too, and a message sent while the
//! agent is busy joins the run in progress. So a run opens whenever pi shows activity, under the run
//! id a client asked for when one is waiting ([`Chat::expect`]), or a new one otherwise. A question
//! the agent asks ends the run with an interrupt (`RUN_FINISHED` with an `interrupt` outcome); the
//! answer opens the next run while pi carries on with the same one, with the paused run as its
//! `parentRunId`, so clients take the question as answered once that run ends. A question that goes
//! away unanswered (the agent stopped or settled) ends its run with a success. When pi settles, the
//! conversation as pi stored it follows as a `MESSAGES_SNAPSHOT`, so every client ends up showing
//! exactly that.
//!
//! One [`Chat`] per agent serves every subscriber, so all of them see the same run and message ids.
//! Snapshots ([`Chat::snapshot`]) keep the ids messages were streamed under, so a client swapping
//! its live messages for the snapshot keeps every message it already shows.

use std::collections::{HashMap, HashSet, VecDeque};

use ag_ui::{
    AssistantMessage, Event, Interrupt, JsonObject, Message, ReasoningMessage, RunStartedEvent,
    TextMessageRole, ToolCall, ToolCallResultEvent, ToolCallStartEvent, ToolMessage,
    ToolResultRole,
};
use serde_json::{Value, json};

use super::InputRequest;
use crate::triggers::header;

/// Interrupt metadata key holding the [`InputRequest`], so clients can render the question.
pub const INPUT_REQUEST_KEY: &str = "tuttofare:inputRequest";

/// Metadata key for the [`header::Header`] of a user message a trigger sent.
///
/// Snapshots put it in the message's metadata. Streamed live, where text messages have no
/// metadata, it follows the message as a `CUSTOM` event of this name, with `messageId` and
/// `trigger`.
pub const TRIGGER_KEY: &str = "tuttofare:trigger";

fn new_run_id() -> String {
    format!("run-{}", uuid::Uuid::now_v7())
}

/// A message a client sent, waiting for pi's copy of it.
#[derive(Debug)]
struct Echo {
    text: String,
    message_id: String,
}

#[derive(Debug)]
pub struct Chat {
    thread_id: String,
    /// The open run, if any.
    run: Option<String>,
    /// A run id a client is waiting for, used by the next run that opens.
    expected: Option<String>,
    /// The assistant message being streamed.
    assistant: Option<String>,
    echoes: VecDeque<Echo>,
    /// Questions raised and not yet answered.
    pending: Vec<InputRequest>,
    /// The run they interrupted and the `RUN_FINISHED` that did it, replayed to late subscribers.
    interrupt: Option<(String, Event)>,
    /// The run the last question paused, until a run goes on from it ([`Chat::open`]) or the
    /// question goes away unanswered ([`Chat::withdraw`]).
    paused: Option<String>,
    /// Ids pi messages were streamed under, by [`message_key`].
    streamed: HashMap<String, String>,
    /// What follows the last snapshot for a client that starts with it, taken by
    /// [`Chat::take_catch_up`].
    snapshot_catch_up: Option<Vec<Event>>,
    seq: u64,
}

impl Chat {
    #[must_use]
    pub fn new(thread_id: &str) -> Self {
        Self {
            thread_id: thread_id.to_owned(),
            run: None,
            expected: None,
            assistant: None,
            echoes: VecDeque::new(),
            pending: Vec::new(),
            interrupt: None,
            paused: None,
            streamed: HashMap::new(),
            snapshot_catch_up: None,
            seq: 0,
        }
    }

    /// Live message ids start after `n`. The ids an earlier server gave stay in the agent's stored
    /// stream, so they must not be given again: starting after the stream's length avoids them, as
    /// each id comes with at least one event.
    #[must_use]
    pub const fn with_ids_after(mut self, n: u64) -> Self {
        self.seq = n;
        self
    }

    /// pi's stored conversation as an AG-UI `MESSAGES_SNAPSHOT`, under the ids its messages were
    /// streamed with. Ids of messages no longer in the history are forgotten.
    pub fn snapshot(&mut self, history: &[Value]) -> Event {
        let keys: Vec<Option<String>> = history.iter().map(message_key).collect();
        let kept: HashSet<&String> = keys.iter().flatten().collect();
        self.streamed.retain(|key, _| kept.contains(key));
        let ids = keys.iter().enumerate().map(|(index, key)| {
            key.as_ref()
                .and_then(|key| self.streamed.get(key))
                .cloned()
                .unwrap_or_else(|| format!("h{index}"))
        });
        let snapshot = snapshot_with_ids(history, ids);
        self.snapshot_catch_up = Some(self.catch_up());
        snapshot
    }

    /// What a client starting with the last snapshot needed after it, as things stood when it was
    /// taken: the run open then, or the questions waiting for an answer.
    pub const fn take_catch_up(&mut self) -> Option<Vec<Event>> {
        self.snapshot_catch_up.take()
    }

    /// pi finished `message`, streamed under `id`.
    fn streamed(&mut self, message: &Value, id: &str) {
        if let Some(key) = message_key(message) {
            self.streamed.insert(key, id.to_owned());
        }
    }

    /// A client sent something as run `run_id`. `message` is its user message (id and text), which
    /// pi will echo back.
    pub fn expect(&mut self, run_id: String, message: Option<(String, String)>) {
        self.expected = Some(run_id);
        if let Some((message_id, text)) = message {
            self.echoes.push_back(Echo { text, message_id });
        }
    }

    /// A send that started no run (pi handled it, or it failed): end the client's wait.
    pub fn release(&mut self, run_id: &str, message_id: Option<&str>) -> Vec<Event> {
        if let Some(message_id) = message_id {
            self.echoes.retain(|echo| echo.message_id != message_id);
        }
        if self.expected.as_deref() == Some(run_id) {
            self.expected = None;
        }
        if self.run.as_deref() == Some(run_id) {
            return self.finish();
        }
        vec![Event::run_finished_success(self.thread_id.as_str(), run_id)]
    }

    /// An answer the client resumed as `run_id` was refused while questions stay open: the client's
    /// run ends with those questions again, so it keeps showing them. Without open questions it is
    /// a plain [`Self::release`].
    pub fn refuse(&mut self, run_id: &str) -> Vec<Event> {
        if self.pending.is_empty() || self.run.as_deref() == Some(run_id) {
            return self.release(run_id, None);
        }
        if self.expected.as_deref() == Some(run_id) {
            self.expected = None;
        }
        let interrupts: Vec<Interrupt> = self.pending.iter().map(interrupt).collect();
        let finished = Event::run_finished_interrupt(self.thread_id.as_str(), run_id, interrupts);
        self.interrupt = Some((run_id.to_owned(), finished.clone()));
        let started = self.started(run_id);
        self.paused = Some(run_id.to_owned());
        vec![started, finished]
    }

    /// What a client that connects now needs after the snapshot: the open run, or the questions
    /// still waiting for an answer.
    #[must_use]
    pub fn catch_up(&self) -> Vec<Event> {
        if let Some((run, finished)) = &self.interrupt {
            return vec![
                Event::run_started(self.thread_id.as_str(), run.as_str()),
                finished.clone(),
            ];
        }
        self.run
            .iter()
            .map(|run| Event::run_started(self.thread_id.as_str(), run.as_str()))
            .collect()
    }

    /// One pi event. `agent_settled` goes through [`Chat::settle`] instead.
    pub fn event(&mut self, event: &Value) -> Vec<Event> {
        let mut out = Vec::new();
        match event["type"].as_str().unwrap_or_default() {
            "agent_start" => self.open(&mut out),
            "message_start"
                if event.pointer("/message/role").and_then(Value::as_str) == Some("assistant") =>
            {
                self.open(&mut out);
                let id = self.next_id();
                out.push(Event::text_message_start(
                    id.as_str(),
                    TextMessageRole::Assistant,
                ));
                self.assistant = Some(id);
            }
            "message_update" => {
                let update = &event["assistantMessageEvent"];
                let (Some(assistant), Some(delta)) =
                    (self.assistant.clone(), update["delta"].as_str())
                else {
                    return out;
                };
                if delta.is_empty() {
                    return out;
                }
                self.open(&mut out);
                match update["type"].as_str() {
                    Some("text_delta") => out.push(Event::text_message_content(assistant, delta)),
                    Some("thinking_delta") => out.push(Event::reasoning_message_content(
                        format!("{assistant}-thinking"),
                        delta,
                    )),
                    _ => {}
                }
            }
            "message_end" => match event.pointer("/message/role").and_then(Value::as_str) {
                Some("assistant") => {
                    if let Some(assistant) = self.assistant.take() {
                        self.streamed(&event["message"], &assistant);
                        out.push(Event::text_message_end(assistant));
                    }
                }
                Some("user") => {
                    let text = message_text(&event["message"]);
                    if text.is_empty() {
                        return out;
                    }
                    // The sender already shows its own message under this id; other clients get it
                    // with the same id.
                    let message_id = match self.echoes.front() {
                        Some(echo) if echo.text == text => {
                            self.echoes.pop_front().map(|echo| echo.message_id)
                        }
                        _ => None,
                    }
                    .unwrap_or_else(|| self.next_id());
                    self.streamed(&event["message"], &message_id);
                    self.open(&mut out);
                    let trigger = header::read(&text);
                    out.extend([
                        Event::text_message_start(message_id.as_str(), TextMessageRole::User),
                        Event::text_message_content(message_id.as_str(), text),
                        Event::text_message_end(message_id.as_str()),
                    ]);
                    if let Some(trigger) = trigger {
                        out.push(Event::custom(
                            TRIGGER_KEY,
                            json!({"messageId": message_id, "trigger": trigger}),
                        ));
                    }
                }
                _ => {}
            },
            "tool_execution_start" => {
                self.open(&mut out);
                let id = event["toolCallId"].as_str().unwrap_or_default();
                let mut start =
                    ToolCallStartEvent::new(id, event["toolName"].as_str().unwrap_or("tool"));
                if let Some(assistant) = &self.assistant {
                    start = start.with_parent_message_id(assistant.as_str());
                }
                out.extend([
                    start.into(),
                    Event::tool_call_args(id, arguments(&event["args"])),
                    Event::tool_call_end(id),
                ]);
            }
            "tool_execution_end" => {
                self.open(&mut out);
                let id = event["toolCallId"].as_str().unwrap_or_default();
                let mut result = ToolCallResultEvent::new(
                    format!("result-{id}"),
                    id,
                    message_text(&event["result"]),
                );
                result.role = Some(ToolResultRole::Tool);
                out.push(result.into());
            }
            _ => {}
        }
        out
    }

    /// pi settled: the stored conversation (when it could be read), then the end of the run.
    pub fn settle(&mut self, history: Option<&[Value]>) -> Vec<Event> {
        // A settled run waits for nothing; the questions it asked are gone.
        self.pending.clear();
        self.interrupt = None;
        // Before the snapshot, which replaces it: whoever reads the snapshot has read it too.
        let mut out: Vec<Event> = self.withdraw().into_iter().collect();
        out.extend(history.map(|history| self.snapshot(history)));
        out.extend(self.finish());
        out
    }

    /// The agent asked a question: the run ends with an interrupt for every open question.
    pub fn ask(&mut self, request: &InputRequest) -> Vec<Event> {
        let mut out = Vec::new();
        // A settle asks the questions it keeps again, so one may already be pending.
        if self.pending.iter().any(|pending| pending.id == request.id) {
            return out;
        }
        self.pending.push(request.clone());
        self.open(&mut out);
        let run = self.run.take().unwrap_or_default();
        let interrupts: Vec<Interrupt> = self.pending.iter().map(interrupt).collect();
        let finished =
            Event::run_finished_interrupt(self.thread_id.as_str(), run.as_str(), interrupts);
        self.paused = Some(run.clone());
        self.interrupt = Some((run, finished.clone()));
        self.assistant = None;
        out.push(finished);
        out
    }

    /// A question was answered, or pi stopped waiting for it.
    pub fn resolved(&mut self, request_id: &str) {
        self.pending.retain(|request| request.id != request_id);
        if self.pending.is_empty() {
            self.interrupt = None;
        }
    }

    /// The process stopped or restarted: nothing will settle the open run.
    pub fn stopped(&mut self) -> Vec<Event> {
        self.pending.clear();
        self.interrupt = None;
        self.echoes.clear();
        let mut out: Vec<Event> = self.withdraw().into_iter().collect();
        out.extend(self.finish());
        out
    }

    fn open(&mut self, out: &mut Vec<Event>) {
        if self.run.is_some() {
            return;
        }
        let run = self.expected.take().unwrap_or_else(new_run_id);
        out.push(self.started(&run));
        self.run = Some(run);
    }

    /// `RUN_STARTED` for `run`. A run that goes on after a question names the run it paused as its
    /// parent: clients take the question as answered once it ends.
    fn started(&mut self, run: &str) -> Event {
        let mut started = RunStartedEvent::new(self.thread_id.as_str(), run);
        started.parent_run_id = self
            .paused
            .take()
            .filter(|paused| paused != run)
            .map(Into::into);
        started.into()
    }

    /// The paused run's question went away unanswered: the run ends, so clients drop the question.
    fn withdraw(&mut self) -> Option<Event> {
        self.paused
            .take()
            .map(|run| Event::run_finished_success(self.thread_id.as_str(), run))
    }

    fn finish(&mut self) -> Vec<Event> {
        self.assistant = None;
        // A client waiting on a run pi folded into one that already ended is released too.
        let expected = self.expected.take();
        self.run
            .take()
            .or(expected)
            .map(|run| Event::run_finished_success(self.thread_id.as_str(), run))
            .into_iter()
            .collect()
    }

    fn next_id(&mut self) -> String {
        self.seq += 1;
        format!("live-{}", self.seq)
    }
}

fn interrupt(request: &InputRequest) -> Interrupt {
    let mut interrupt =
        Interrupt::new(request.id.as_str(), "input").with_message(request.title.as_str());
    let mut metadata = JsonObject::new();
    metadata.insert(INPUT_REQUEST_KEY.into(), json!(request));
    interrupt.metadata = Some(metadata);
    interrupt.expires_at = request
        .expires_at
        .and_then(|at| jiff::Timestamp::from_millisecond(at).ok())
        .map(|at| at.to_string());
    interrupt
}

/// Tool arguments as the JSON text AG-UI carries; none counts as `{}`.
fn arguments(args: &Value) -> String {
    if args.is_null() {
        "{}".into()
    } else {
        args.to_string()
    }
}

fn metadata(value: Value) -> Option<JsonObject> {
    match value {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// The text blocks of a pi message (or tool result), joined. Content may be a plain string.
pub(crate) fn message_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Identifies a pi message across its live events and the stored history: its role and the
/// timestamp pi gave it. `None` when it has no timestamp.
fn message_key(message: &Value) -> Option<String> {
    let role = message["role"].as_str()?;
    let timestamp = message["timestamp"].as_i64()?;
    Some(format!("{role}@{timestamp}"))
}

/// pi's stored conversation as an AG-UI `MESSAGES_SNAPSHOT`, one id per history entry. Thinking
/// becomes `reasoning` messages just before their assistant message.
fn snapshot_with_ids(history: &[Value], ids: impl Iterator<Item = String>) -> Event {
    let mut messages = Vec::new();
    for (message, id) in history.iter().zip(ids) {
        match message["role"].as_str().unwrap_or_default() {
            "user" => {
                let text = message_text(message);
                if !text.is_empty() {
                    let trigger = header::read(&text);
                    let mut user = Message::user(id, text);
                    if let (Message::User(user), Some(trigger)) = (&mut user, trigger) {
                        user.metadata = metadata(json!({ TRIGGER_KEY: trigger }));
                    }
                    messages.push(user);
                }
            }
            "assistant" => {
                let blocks = message["content"].as_array().map_or_default(Vec::as_slice);
                let mut text = Vec::new();
                let mut tool_calls = Vec::new();
                for (n, block) in blocks.iter().enumerate() {
                    match block["type"].as_str() {
                        Some("thinking") => {
                            if let Some(thinking) =
                                block["thinking"].as_str().filter(|t| !t.is_empty())
                            {
                                messages.push(Message::Reasoning(ReasoningMessage {
                                    id: format!("{id}-r{n}").into(),
                                    content: thinking.to_owned(),
                                    ..Default::default()
                                }));
                            }
                        }
                        Some("text") => text.extend(block["text"].as_str()),
                        Some("toolCall") => tool_calls.push(ToolCall::new(
                            block["id"].as_str().unwrap_or_default(),
                            block["name"].as_str().unwrap_or("tool"),
                            arguments(&block["arguments"]),
                        )),
                        _ => {}
                    }
                }
                let failed = matches!(message["stopReason"].as_str(), Some("error" | "aborted"));
                messages.push(Message::Assistant(AssistantMessage {
                    id: id.into(),
                    content: (!text.is_empty()).then(|| text.join("\n")),
                    tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
                    metadata: failed
                        .then(|| {
                            metadata(json!({
                                "stopReason": message["stopReason"],
                                "errorMessage": message["errorMessage"],
                            }))
                        })
                        .flatten(),
                    ..Default::default()
                }));
            }
            "toolResult" => {
                let text = message_text(message);
                messages.push(Message::Tool(ToolMessage {
                    id: id.into(),
                    tool_call_id: message["toolCallId"].as_str().unwrap_or_default().into(),
                    error: (message["isError"] == true).then(|| text.clone()),
                    content: text.into(),
                    ..Default::default()
                }));
            }
            kind @ ("bashExecution" | "compactionSummary") => {
                let text = Some(message_text(message))
                    .filter(|text| !text.is_empty())
                    .or_else(|| message["summary"].as_str().map(str::to_owned))
                    .or_else(|| message["command"].as_str().map(str::to_owned));
                if let Some(text) = text {
                    let mut system = Message::system(id, text);
                    if let Message::System(system) = &mut system {
                        system.metadata = metadata(json!({"kind": kind}));
                    }
                    messages.push(system);
                }
            }
            _ => {}
        }
    }
    Event::messages_snapshot(messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::InputKind;

    fn types(events: &[Value]) -> Vec<&str> {
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect()
    }

    /// Events as the JSON clients receive.
    fn json(events: impl IntoIterator<Item = Event>) -> Vec<Value> {
        events
            .into_iter()
            .map(|event| serde_json::to_value(event).unwrap())
            .collect()
    }

    fn run(chat: &mut Chat, events: &[Value]) -> Vec<Value> {
        json(events.iter().flat_map(|event| chat.event(event)))
    }

    fn question() -> InputRequest {
        InputRequest {
            kind: InputKind::Select,
            title: "Deploy now?".into(),
            options: vec!["Yes".into(), "Later".into()],
            asked_at: 1,
            ..InputRequest::new("ui-1".into())
        }
    }

    #[test]
    fn uses_the_clients_run_and_message_ids() {
        let mut chat = Chat::new("agent-1");
        chat.expect("run-a".into(), Some(("msg-a".into(), "hi".into())));
        let mut events = run(
            &mut chat,
            &[
                json!({"type": "agent_start"}),
                json!({"type": "message_end", "message": {"role": "user", "content": "hi"}}),
                json!({"type": "message_start", "message": {"role": "assistant"}}),
                json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "Hello"}}),
                json!({"type": "message_end", "message": {"role": "assistant"}}),
            ],
        );
        events.extend(json(chat.settle(None)));
        assert_eq!(
            types(&events),
            [
                "RUN_STARTED",
                "TEXT_MESSAGE_START",
                "TEXT_MESSAGE_CONTENT",
                "TEXT_MESSAGE_END",
                "TEXT_MESSAGE_START",
                "TEXT_MESSAGE_CONTENT",
                "TEXT_MESSAGE_END",
                "RUN_FINISHED",
            ]
        );
        assert_eq!(events[0]["runId"], "run-a");
        assert_eq!(events[1]["messageId"], "msg-a");
        assert_eq!(events[1]["role"], "user");
        assert_eq!(events[7]["runId"], "run-a");
    }

    #[test]
    fn questions_interrupt_the_run_and_late_subscribers_see_them() {
        let mut chat = Chat::new("agent-1");
        run(&mut chat, &[json!({"type": "agent_start"})]);
        let asked = json(chat.ask(&question()));
        assert_eq!(types(&asked), ["RUN_FINISHED"]);
        let interrupt = &asked[0]["outcome"]["interrupts"][0];
        assert_eq!(asked[0]["outcome"]["type"], "interrupt");
        assert_eq!(interrupt["id"], "ui-1");
        assert_eq!(
            interrupt["metadata"][INPUT_REQUEST_KEY]["options"],
            json!(["Yes", "Later"])
        );

        let catch_up = json(chat.catch_up());
        assert_eq!(types(&catch_up), ["RUN_STARTED", "RUN_FINISHED"]);
        assert_eq!(catch_up[0]["runId"], asked[0]["runId"]);

        // The answer resumes as the client's next run.
        chat.resolved("ui-1");
        chat.expect("run-b".into(), None);
        assert!(json(chat.catch_up()).is_empty(), "nothing to catch up on");
        let resumed = run(
            &mut chat,
            &[
                json!({"type": "tool_execution_end", "toolCallId": "t", "result": {"content": "Yes"}}),
            ],
        );
        assert_eq!(types(&resumed), ["RUN_STARTED", "TOOL_CALL_RESULT"]);
        assert_eq!(resumed[0]["runId"], "run-b");
        assert_eq!(resumed[1]["content"], "Yes");
    }

    #[test]
    fn the_run_after_an_answer_names_the_one_it_paused() {
        let mut chat = Chat::new("agent-1");
        run(&mut chat, &[json!({"type": "agent_start"})]);
        let asked = json(chat.ask(&question()));
        chat.resolved("ui-1");
        let resumed = run(
            &mut chat,
            &[
                json!({"type": "tool_execution_end", "toolCallId": "t", "result": {"content": "Yes"}}),
            ],
        );
        assert_eq!(resumed[0]["parentRunId"], asked[0]["runId"]);
        // Only that run: the one after it starts afresh.
        chat.settle(None);
        let next = run(&mut chat, &[json!({"type": "agent_start"})]);
        assert!(next[0].get("parentRunId").is_none(), "{}", next[0]);
    }

    #[test]
    fn questions_that_go_away_unanswered_end_their_run() {
        let stop: fn(&mut Chat) -> Vec<Event> = Chat::stopped;
        let settle: fn(&mut Chat) -> Vec<Event> = |chat| chat.settle(None);
        for end in [stop, settle] {
            let mut chat = Chat::new("agent-1");
            run(&mut chat, &[json!({"type": "agent_start"})]);
            let asked = json(chat.ask(&question()));
            let ended = json(end(&mut chat));
            assert_eq!(types(&ended), ["RUN_FINISHED"]);
            assert_eq!(ended[0]["runId"], asked[0]["runId"]);
            assert_eq!(ended[0]["outcome"]["type"], "success");
        }
    }

    #[test]
    fn a_settle_ends_the_unanswered_question_before_its_snapshot() {
        let mut chat = Chat::new("agent-1");
        run(&mut chat, &[json!({"type": "agent_start"})]);
        chat.ask(&question());
        let settled = json(chat.settle(Some(&[])));
        assert_eq!(types(&settled), ["RUN_FINISHED", "MESSAGES_SNAPSHOT"]);
    }

    #[test]
    fn asking_an_open_question_again_changes_nothing() {
        let mut chat = Chat::new("agent-1");
        run(&mut chat, &[json!({"type": "agent_start"})]);
        chat.ask(&question());
        let again = json(chat.ask(&question()));
        assert_eq!(types(&again), Vec::<&str>::new());
        let catch_up = json(chat.catch_up());
        assert_eq!(
            catch_up[1]["outcome"]["interrupts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn refused_answers_ask_again() {
        let mut chat = Chat::new("agent-1");
        run(&mut chat, &[json!({"type": "agent_start"})]);
        chat.ask(&question());
        // The client resumes as run-b, but the answer is refused: the question stays open.
        chat.expect("run-b".into(), None);
        let refused = json(chat.refuse("run-b"));
        assert_eq!(types(&refused), ["RUN_STARTED", "RUN_FINISHED"]);
        assert_ne!(
            refused[0]["parentRunId"],
            Value::Null,
            "goes on from the paused run"
        );
        assert_eq!(refused[1]["runId"], "run-b");
        assert_eq!(refused[1]["outcome"]["type"], "interrupt");
        assert_eq!(refused[1]["outcome"]["interrupts"][0]["id"], "ui-1");
        let catch_up = json(chat.catch_up());
        assert_eq!(catch_up[1]["runId"], "run-b", "late subscribers see it too");
        // With nothing open, a refusal only ends the client's wait.
        chat.resolved("ui-1");
        chat.expect("run-c".into(), None);
        let released = json(chat.refuse("run-c"));
        assert_eq!(types(&released), ["RUN_FINISHED"]);
        assert_eq!(released[0]["outcome"]["type"], "success");
    }

    #[test]
    fn releases_sends_that_start_no_run_and_closes_runs_on_stop() {
        let mut chat = Chat::new("agent-1");
        chat.expect("run-a".into(), Some(("msg-a".into(), "/compact".into())));
        let released = json(chat.release("run-a", Some("msg-a")));
        assert_eq!(types(&released), ["RUN_FINISHED"]);
        assert_eq!(released[0]["runId"], "run-a");

        run(&mut chat, &[json!({"type": "agent_start"})]);
        assert_eq!(types(&json(chat.catch_up())), ["RUN_STARTED"]);
        assert_eq!(types(&json(chat.stopped())), ["RUN_FINISHED"]);
        assert!(json(chat.stopped()).is_empty(), "the run is already closed");
    }

    #[test]
    fn tags_trigger_messages_live_and_in_snapshots() {
        let text = format!(
            "{}Check Orbit.",
            header::write(crate::triggers::TriggerKind::Watch, "Orbit", 1_000)
        );
        let trigger = json!({"kind": "watch", "name": "Orbit", "at": 1_000});
        let message = json!({"role": "user", "content": text, "timestamp": 7});

        let mut chat = Chat::new("agent-1");
        let events = run(
            &mut chat,
            &[json!({"type": "message_end", "message": message})],
        );
        let custom = events.last().unwrap();
        assert_eq!(custom["type"], "CUSTOM");
        assert_eq!(custom["name"], TRIGGER_KEY);
        assert_eq!(custom["value"]["messageId"], events[1]["messageId"]);
        assert_eq!(custom["value"]["trigger"], trigger);

        let snapshot = serde_json::to_value(chat.snapshot(&[
            message,
            json!({"role": "user", "content": "[watch trigger, but not really]\nhi"}),
        ]))
        .unwrap();
        assert_eq!(
            snapshot["messages"][0]["metadata"],
            json!({ TRIGGER_KEY: trigger })
        );
        assert_eq!(snapshot["messages"][0]["id"], events[1]["messageId"]);
        assert!(snapshot["messages"][1].get("metadata").is_none());
    }

    #[test]
    fn snapshots_pi_history_as_agui_messages() {
        let snapshot = serde_json::to_value(Chat::new("agent-1").snapshot(&[
            json!({"role": "user", "content": [{"type": "text", "text": "list files"}]}),
            json!({"role": "assistant", "content": [
                {"type": "thinking", "thinking": "use ls"},
                {"type": "toolCall", "id": "c1", "name": "bash", "arguments": {"command": "ls"}},
            ]}),
            json!({"role": "toolResult", "toolCallId": "c1", "toolName": "bash", "content": [{"type": "text", "text": "a"}], "isError": true}),
            json!({"role": "assistant", "content": [], "stopReason": "error", "errorMessage": "rate limited"}),
            json!({"role": "system", "content": "hidden"}),
        ]))
        .unwrap();
        assert_eq!(
            snapshot["messages"],
            json!([
                {"id": "h0", "role": "user", "content": "list files"},
                {"id": "h1-r0", "role": "reasoning", "content": "use ls"},
                {"id": "h1", "role": "assistant", "toolCalls": [
                    {"id": "c1", "type": "function", "function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}},
                ]},
                {"id": "h2", "role": "tool", "toolCallId": "c1", "content": "a", "error": "a"},
                {"id": "h3", "role": "assistant", "metadata": {"stopReason": "error", "errorMessage": "rate limited"}},
            ])
        );
    }

    #[test]
    fn snapshots_keep_the_ids_messages_streamed_under() {
        let mut chat = Chat::new("agent-1");
        let history = [
            json!({"role": "user", "content": "old", "timestamp": 1}),
            json!({"role": "user", "content": "hi", "timestamp": 2}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "Hello"}], "timestamp": 3}),
        ];
        chat.expect("run-a".into(), Some(("msg-a".into(), "hi".into())));
        run(
            &mut chat,
            &[
                json!({"type": "message_end", "message": history[1]}),
                json!({"type": "message_start", "message": {"role": "assistant"}}),
                json!({"type": "message_end", "message": history[2]}),
            ],
        );
        let ids = |event: Event| -> Vec<Value> {
            let snapshot = serde_json::to_value(event).unwrap();
            snapshot["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|message| message["id"].clone())
                .collect()
        };
        assert_eq!(ids(chat.snapshot(&history)), ["h0", "msg-a", "live-1"]);
        // Still so in later snapshots, after the run settled and once pi appends more.
        chat.settle(None);
        let mut longer = history.to_vec();
        longer.push(json!({"role": "user", "content": "more", "timestamp": 4}));
        assert_eq!(ids(chat.snapshot(&longer)), ["h0", "msg-a", "live-1", "h3"]);
        // Messages gone from the history (compaction) are forgotten.
        chat.snapshot(&longer[2..]);
        assert_eq!(chat.streamed.len(), 1);
    }

    /// A whole conversation as the web app receives it. `apps/web/src/lib/agui.test.ts` replays
    /// this file through TanStack AI, so the two sides agree on the protocol. Rewrite it with
    /// `TUTTOFARE_UPDATE_FIXTURES=1 cargo test -p tuttofare-server agui`.
    #[test]
    fn matches_the_web_fixture() {
        let mut chat = Chat::new("agent-1");
        let history = [
            json!({"role": "user", "content": "deploy", "timestamp": 1}),
            json!({"role": "assistant", "content": [
                {"type": "thinking", "thinking": "ask first"},
                {"type": "toolCall", "id": "c1", "name": "ask_user", "arguments": {"question": "Deploy now?", "options": ["Yes", "Later"]}},
            ], "timestamp": 2}),
            json!({"role": "toolResult", "toolCallId": "c1", "toolName": "ask_user", "content": [{"type": "text", "text": "Yes"}], "timestamp": 3}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "Deployed."}], "timestamp": 4}),
        ];
        let mut events = Vec::new();
        chat.expect("run-a".into(), Some(("msg-a".into(), "deploy".into())));
        events.extend(run(
            &mut chat,
            &[
                json!({"type": "agent_start"}),
                json!({"type": "message_end", "message": history[0]}),
                json!({"type": "message_start", "message": {"role": "assistant"}}),
                json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_delta", "delta": "ask first"}}),
                json!({"type": "message_end", "message": history[1]}),
                json!({"type": "tool_execution_start", "toolCallId": "c1", "toolName": "ask_user", "args": {"question": "Deploy now?", "options": ["Yes", "Later"]}}),
            ],
        ));
        events.extend(json(chat.ask(&question())));
        chat.resolved("ui-1");
        chat.expect("run-b".into(), None);
        events.extend(run(
            &mut chat,
            &[
                json!({"type": "tool_execution_end", "toolCallId": "c1", "result": {"content": [{"type": "text", "text": "Yes"}]}}),
                json!({"type": "message_start", "message": {"role": "assistant"}}),
                json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "Deployed."}}),
                json!({"type": "message_end", "message": history[3]}),
            ],
        ));
        events.extend(json(chat.settle(Some(&history))));

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../web/src/lib/fixtures/agui-conversation.json");
        let text = format!("{}\n", serde_json::to_string_pretty(&events).unwrap());
        if std::env::var_os("TUTTOFARE_UPDATE_FIXTURES").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &text).unwrap();
        }
        let expected = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(text, expected, "stale fixture; see this test's doc comment");
    }
}
