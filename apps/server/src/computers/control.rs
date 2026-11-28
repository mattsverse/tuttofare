//! Who controls a computer's screen: one person at a time, or else the agent.
//!
//! A person takes control from the screen viewer and keeps it by renewing it at least every
//! [`LEASE`]. It ends when they hand it back, when their page stops renewing it (it closed), or
//! after [`IDLE`] without input. Control lives in memory, so a server restart hands every computer
//! back to its agent.
//!
//! The agent asks a person to take over with `request_takeover`. The request waits here until
//! whoever takes control hands it back, or a person declines it.
//!
//! Computers are named by the agent that owns them: the agent at the top of a tree, whose
//! sub-agents share its computer and so its control.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::{broadcast, oneshot};
use utoipa::ToSchema;

use crate::auth::User;
use crate::time::now_millis;

/// How long control lasts without a renewal from the person's page.
pub const LEASE: Duration = Duration::from_secs(60);
/// How long control lasts without input from the person.
pub const IDLE: Duration = Duration::from_mins(10);
const SWEEP_EVERY: Duration = Duration::from_secs(10);
const CHANGES: usize = 64;

/// The person in control of a computer's screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ComputerControl {
    pub user_id: String,
    pub user_name: String,
    /// When they took control, in epoch milliseconds.
    pub since: i64,
    /// The task they are showing the agent, while they record it (Teach).
    pub teach: Option<TeachSession>,
}

/// A person records how they do a task, for the agent to write it up as a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct TeachSession {
    /// Names the recording, so commands for an old one (in the box, or from a page) never reach a
    /// newer one.
    pub id: String,
    /// What the task achieves, in the person's words.
    pub outcome: String,
    /// True while the recording is paused.
    pub paused: bool,
    /// True until the recorder in the box records: nothing done before would be kept.
    pub starting: bool,
    /// True once the person stopped it, while the recording ends and reaches the agent.
    pub stopping: bool,
}

/// Why a Teach session could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeachRefused {
    /// The person does not have control of the computer.
    NotInControl,
    /// They are already recording.
    AlreadyTeaching,
}

/// Control of the computer owned by `agent_id` changed: `control` is who has it now, if anyone.
#[derive(Debug, Clone)]
pub struct ControlChange {
    pub agent_id: String,
    pub control: Option<ComputerControl>,
    /// Control ended during a Teach session that did not finish: the id of its recording, which is
    /// to be thrown away.
    pub abandoned_teach: Option<String>,
}

/// How an agent's request for a person ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeoverOutcome {
    /// Someone took control and handed it back, with what they want the agent to know.
    HandedBack { by: String, note: Option<String> },
    /// Someone declined to take over.
    Declined { by: String },
    /// Someone took control, but it ended without a handback.
    Lapsed { by: String, why: &'static str },
    /// Nobody answered in time.
    TimedOut,
    /// The agent stopped waiting: its run was stopped or its process exited.
    Cancelled,
}

impl TakeoverOutcome {
    /// A short name, for the tool's result.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::HandedBack { .. } => "handed_back",
            Self::Declined { .. } => "declined",
            Self::Lapsed { .. } => "lapsed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
        }
    }

    /// What the agent reads.
    #[must_use]
    pub fn message(&self) -> String {
        const LOOK_AGAIN: &str = "Look at the screen again before you go on: it may have changed.";
        match self {
            Self::HandedBack { by, note: None } => {
                format!("{by} handed the computer back. {LOOK_AGAIN}")
            }
            Self::HandedBack {
                by,
                note: Some(note),
            } => format!("{by} handed the computer back. Their note:\n\n{note}\n\n{LOOK_AGAIN}"),
            Self::Declined { by } => {
                format!("{by} declined to take over. Find another way, or ask them what to do.")
            }
            Self::Lapsed { by, why } => format!(
                "{by} took control, but it ended because {why}, without a handback. Check \
                 whether what you needed was done. {LOOK_AGAIN}"
            ),
            Self::TimedOut => {
                "Nobody took over in time. Find another way, or ask again later.".to_owned()
            }
            Self::Cancelled => "The request was withdrawn.".to_owned(),
        }
    }
}

struct Held {
    control: ComputerControl,
    renewed: Instant,
    active: Instant,
}

struct Request {
    id: String,
    agent_id: String,
    answer: oneshot::Sender<TakeoverOutcome>,
}

#[derive(Default)]
struct State {
    /// By the agent that owns the computer.
    held: HashMap<String, Held>,
    /// Open requests, by the agent that owns the computer.
    requests: HashMap<String, Vec<Request>>,
}

/// Control of every computer's screen.
#[derive(Clone)]
pub struct Controls {
    state: Arc<Mutex<State>>,
    changes: broadcast::Sender<ControlChange>,
}

impl std::fmt::Debug for Controls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Controls").finish_non_exhaustive()
    }
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            state: Arc::default(),
            changes: broadcast::channel(CHANGES).0,
        }
    }
}

/// Someone else has control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken(pub ComputerControl);

impl Controls {
    /// Changes of control from now on.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<ControlChange> {
        self.changes.subscribe()
    }

    /// Who has control of the computer `owner` owns, if anyone.
    #[must_use]
    pub fn holder(&self, owner: &str) -> Option<ComputerControl> {
        lock(&self.state)
            .held
            .get(owner)
            .map(|held| held.control.clone())
    }

    /// Waits until nobody has control of the computer `owner` owns, for at most `limit`. True when
    /// nobody has it (at once, when nobody had).
    pub async fn wait_free(&self, owner: &str, limit: Duration) -> bool {
        let mut changes = self.subscribe();
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            // Subscribed before looking, so a handback in between is not missed.
            if self.holder(owner).is_none() {
                return true;
            }
            match tokio::time::timeout_at(deadline, changes.recv()).await {
                Err(_) => return false,
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return self.holder(owner).is_none();
                }
                Ok(Ok(_) | Err(broadcast::error::RecvError::Lagged(_))) => {}
            }
        }
    }

    /// Gives `user` control, or renews theirs. `active` says the person used the screen since the
    /// last renewal.
    ///
    /// # Errors
    ///
    /// [`Taken`] when someone else has control.
    pub fn take(&self, owner: &str, user: &User, active: bool) -> Result<ComputerControl, Taken> {
        self.take_at(owner, user, active, Instant::now())
    }

    fn take_at(
        &self,
        owner: &str,
        user: &User,
        active: bool,
        now: Instant,
    ) -> Result<ComputerControl, Taken> {
        let mut state = lock(&self.state);
        if let Some(held) = state.held.get_mut(owner) {
            if held.control.user_id != user.id {
                return Err(Taken(held.control.clone()));
            }
            held.renewed = now;
            if active {
                held.active = now;
            }
            return Ok(held.control.clone());
        }
        let control = ComputerControl {
            user_id: user.id.clone(),
            user_name: user.name.clone(),
            since: now_millis(),
            teach: None,
        };
        state.held.insert(
            owner.to_owned(),
            Held {
                control: control.clone(),
                renewed: now,
                active: now,
            },
        );
        drop(state);
        self.publish(owner, Some(control.clone()), None);
        Ok(control)
    }

    /// `user_id`, in control, starts recording how they do `outcome`. Returns control as it is now,
    /// with the new session and its recording's id.
    ///
    /// # Errors
    ///
    /// When they do not have control, or a session is under way (stopping included).
    pub fn start_teach(
        &self,
        owner: &str,
        user_id: &str,
        outcome: String,
    ) -> Result<ComputerControl, TeachRefused> {
        let mut state = lock(&self.state);
        let held = state
            .held
            .get_mut(owner)
            .filter(|held| held.control.user_id == user_id)
            .ok_or(TeachRefused::NotInControl)?;
        if held.control.teach.is_some() {
            return Err(TeachRefused::AlreadyTeaching);
        }
        held.control.teach = Some(TeachSession {
            id: uuid::Uuid::now_v7().to_string(),
            outcome,
            paused: false,
            starting: true,
            stopping: false,
        });
        held.active = Instant::now();
        let control = held.control.clone();
        drop(state);
        self.publish(owner, Some(control.clone()), None);
        Ok(control)
    }

    /// `user_id`'s session, while they record (not while it starts, nor once they stopped).
    #[must_use]
    pub fn recording(&self, owner: &str, user_id: &str) -> Option<TeachSession> {
        lock(&self.state)
            .held
            .get(owner)
            .filter(|held| held.control.user_id == user_id)
            .and_then(|held| held.control.teach.clone())
            .filter(|teach| !teach.starting && !teach.stopping)
    }

    /// The recorder of `user_id`'s session `id` records now. False when the session is gone.
    #[must_use]
    pub fn started_teach(&self, owner: &str, user_id: &str, id: &str) -> bool {
        let mut state = lock(&self.state);
        let Some(held) = state
            .held
            .get_mut(owner)
            .filter(|held| held.control.user_id == user_id)
        else {
            return false;
        };
        let Some(teach) = held
            .control
            .teach
            .as_mut()
            .filter(|teach| teach.id == id && teach.starting)
        else {
            return false;
        };
        teach.starting = false;
        let control = held.control.clone();
        drop(state);
        self.publish(owner, Some(control), None);
        true
    }

    /// Changes `user_id`'s session `id` while they record. False when it is not recording.
    fn change_teach(
        &self,
        owner: &str,
        user_id: &str,
        id: &str,
        change: impl FnOnce(&mut TeachSession),
    ) -> bool {
        let mut state = lock(&self.state);
        let Some(held) = state
            .held
            .get_mut(owner)
            .filter(|held| held.control.user_id == user_id)
        else {
            return false;
        };
        let Some(teach) = held
            .control
            .teach
            .as_mut()
            .filter(|teach| teach.id == id && !teach.starting && !teach.stopping)
        else {
            return false;
        };
        change(teach);
        held.active = Instant::now();
        let control = held.control.clone();
        drop(state);
        self.publish(owner, Some(control), None);
        true
    }

    /// Marks `user_id`'s session `id` paused or not. False when it is not recording.
    #[must_use]
    pub fn pause_teach(&self, owner: &str, user_id: &str, id: &str, paused: bool) -> bool {
        self.change_teach(owner, user_id, id, |teach| teach.paused = paused)
    }

    /// `user_id` stops their recording: the session stays, `stopping`, until
    /// [`Self::finish_teach`], so no other can start meanwhile. The session, when they recorded.
    #[must_use]
    pub fn stop_teach(
        &self,
        owner: &str,
        user_id: &str,
        expected: Option<&str>,
    ) -> Option<TeachSession> {
        let mut state = lock(&self.state);
        let held = state
            .held
            .get_mut(owner)
            .filter(|held| held.control.user_id == user_id)?;
        let teach = held.control.teach.as_mut().filter(|teach| {
            !teach.starting && !teach.stopping && expected.is_none_or(|id| id == teach.id)
        })?;
        teach.stopping = true;
        let stopped = teach.clone();
        let control = held.control.clone();
        drop(state);
        self.publish(owner, Some(control), None);
        Some(stopped)
    }

    /// Ends `user_id`'s session `id` and hands the computer back to the agent, as
    /// [`Self::release`] does. False when the session is gone: control ended meanwhile, and its
    /// recording was given up.
    #[must_use]
    pub fn finish_teach(&self, owner: &str, user_id: &str, id: &str) -> bool {
        let mut state = lock(&self.state);
        let ours = state.held.get(owner).is_some_and(|held| {
            held.control.user_id == user_id
                && held
                    .control
                    .teach
                    .as_ref()
                    .is_some_and(|teach| teach.id == id)
        });
        if !ours {
            return false;
        }
        let Some(held) = state.held.remove(owner) else {
            return false;
        };
        let requests = state.requests.remove(owner).unwrap_or_default();
        drop(state);
        let outcome = TakeoverOutcome::HandedBack {
            by: held.control.user_name,
            note: None,
        };
        for request in requests {
            answer(request, outcome.clone());
        }
        self.publish(owner, None, None);
        true
    }

    /// Drops `user_id`'s session `id` whose recording did not start, keeping their control.
    pub fn cancel_teach(&self, owner: &str, user_id: &str, id: &str) {
        let mut state = lock(&self.state);
        let Some(held) = state.held.get_mut(owner).filter(|held| {
            held.control.user_id == user_id
                && held
                    .control
                    .teach
                    .as_ref()
                    .is_some_and(|teach| teach.id == id)
        }) else {
            return;
        };
        held.control.teach = None;
        let control = held.control.clone();
        drop(state);
        self.publish(owner, Some(control), None);
    }

    /// Keeps `user_id`'s control. `active` says the person used the screen since the last renewal.
    /// False when they no longer have it (handed back or lapsed): a renewal never takes control.
    #[must_use]
    pub fn renew(&self, owner: &str, user_id: &str, active: bool) -> bool {
        let now = Instant::now();
        let mut state = lock(&self.state);
        match state.held.get_mut(owner) {
            Some(held) if held.control.user_id == user_id => {
                held.renewed = now;
                if active {
                    held.active = now;
                }
                true
            }
            _ => false,
        }
    }

    /// Records input from `user_id` on the screen. True when they have control, so the input may
    /// reach the computer.
    #[must_use]
    pub fn input(&self, owner: &str, user_id: &str) -> bool {
        let mut state = lock(&self.state);
        match state.held.get_mut(owner) {
            Some(held) if held.control.user_id == user_id => {
                held.active = Instant::now();
                true
            }
            _ => false,
        }
    }

    /// `user_id` hands control back to the agent, answering its open requests. False when they did
    /// not have it.
    #[must_use]
    pub fn release(&self, owner: &str, user_id: &str, note: Option<String>) -> bool {
        let mut state = lock(&self.state);
        if state
            .held
            .get(owner)
            .is_none_or(|held| held.control.user_id != user_id)
        {
            return false;
        }
        let Some(held) = state.held.remove(owner) else {
            return false;
        };
        let requests = state.requests.remove(owner).unwrap_or_default();
        drop(state);
        let abandoned = held.control.teach.map(|teach| teach.id);
        let outcome = TakeoverOutcome::HandedBack {
            by: held.control.user_name,
            note,
        };
        for request in requests {
            answer(request, outcome.clone());
        }
        self.publish(owner, None, abandoned);
        true
    }

    /// `user` is done with the agent `agent_id`'s request `id`: when they have control they hand it
    /// back, answering every request for the computer; when nobody has control only this request
    /// is answered. False when there is no such request.
    ///
    /// # Errors
    ///
    /// [`Taken`] when someone else has control: only they can hand it back.
    pub fn finish(
        &self,
        owner: &str,
        agent_id: &str,
        id: &str,
        user: &User,
        note: Option<String>,
    ) -> Result<bool, Taken> {
        let mut state = lock(&self.state);
        let open = state.requests.get(owner).is_some_and(|requests| {
            requests
                .iter()
                .any(|request| request.id == id && request.agent_id == agent_id)
        });
        let (released, requests) = match state.held.get(owner).map(|held| &held.control) {
            Some(control) if control.user_id != user.id => {
                return Err(Taken(control.clone()));
            }
            // A stale answer changes nothing, control included.
            _ if !open => return Ok(false),
            Some(_) => {
                let abandoned = state
                    .held
                    .remove(owner)
                    .and_then(|held| held.control.teach.map(|teach| teach.id));
                (
                    Some(abandoned),
                    state.requests.remove(owner).unwrap_or_default(),
                )
            }
            None => {
                let open = state.requests.entry(owner.to_owned()).or_default();
                let Some(index) = open
                    .iter()
                    .position(|request| request.id == id && request.agent_id == agent_id)
                else {
                    return Ok(false);
                };
                (None, vec![open.swap_remove(index)])
            }
        };
        drop(state);
        let outcome = TakeoverOutcome::HandedBack {
            by: user.name.clone(),
            note,
        };
        let found = requests
            .iter()
            .any(|request| request.id == id && request.agent_id == agent_id);
        for request in requests {
            answer(request, outcome.clone());
        }
        if let Some(abandoned) = released {
            self.publish(owner, None, abandoned);
        }
        Ok(found)
    }

    /// Withdraws every open request of `agent_id`: its run ended or its process exited, so nobody
    /// waits for the answer.
    pub fn cancel_agent(&self, agent_id: &str) {
        let withdrawn: Vec<Request> = {
            let mut state = lock(&self.state);
            state
                .requests
                .values_mut()
                .flat_map(|requests| {
                    let (mine, others): (Vec<Request>, Vec<Request>) = std::mem::take(requests)
                        .into_iter()
                        .partition(|request| request.agent_id == agent_id);
                    *requests = others;
                    mine
                })
                .collect::<Vec<_>>()
        };
        for request in withdrawn {
            answer(request, TakeoverOutcome::Cancelled);
        }
    }

    /// Ends control of the computer, whoever has it, answering open requests with `why` (the
    /// computer was deleted).
    pub fn forget(&self, owner: &str, why: &'static str) {
        let mut state = lock(&self.state);
        let held = state.held.remove(owner);
        let requests = state.requests.remove(owner).unwrap_or_default();
        drop(state);
        let by = held
            .as_ref()
            .map_or_else(String::new, |held| held.control.user_name.clone());
        for request in requests {
            answer(
                request,
                TakeoverOutcome::Lapsed {
                    by: by.clone(),
                    why,
                },
            );
        }
        if let Some(held) = held {
            self.publish(owner, None, held.control.teach.map(|teach| teach.id));
        }
    }

    /// The agent `agent_id` asks for a person to take over the computer `owner` owns. `id` names
    /// the request (the agent's question). The receiver gets the outcome.
    #[must_use]
    pub fn request(
        &self,
        owner: &str,
        agent_id: &str,
        id: &str,
    ) -> oneshot::Receiver<TakeoverOutcome> {
        let (sender, receiver) = oneshot::channel();
        lock(&self.state)
            .requests
            .entry(owner.to_owned())
            .or_default()
            .push(Request {
                id: id.to_owned(),
                agent_id: agent_id.to_owned(),
                answer: sender,
            });
        receiver
    }

    /// Answers the open request `id` of `agent_id`. False when there is none.
    #[must_use]
    pub fn resolve(&self, agent_id: &str, id: &str, outcome: TakeoverOutcome) -> bool {
        let request = {
            let mut state = lock(&self.state);
            state.requests.values_mut().find_map(|requests| {
                let index = requests
                    .iter()
                    .position(|request| request.id == id && request.agent_id == agent_id)?;
                Some(requests.swap_remove(index))
            })
        };
        request.is_some_and(|request| {
            answer(request, outcome);
            true
        })
    }

    /// Ends control that has not been renewed for [`LEASE`] or used for [`IDLE`] by `now`.
    /// Returns how many ended.
    #[must_use]
    pub fn sweep_at(&self, now: Instant) -> usize {
        let mut state = lock(&self.state);
        let lapsed: Vec<(String, &'static str)> = state
            .held
            .iter()
            .filter_map(|(owner, held)| {
                let why = if now.saturating_duration_since(held.renewed) >= LEASE {
                    "they closed the screen"
                } else if now.saturating_duration_since(held.active) >= IDLE {
                    "they did not use the screen for 10 minutes"
                } else {
                    return None;
                };
                Some((owner.clone(), why))
            })
            .collect();
        let mut ended = Vec::with_capacity(lapsed.len());
        for (owner, why) in lapsed {
            if let Some(held) = state.held.remove(&owner) {
                let requests = state.requests.remove(&owner).unwrap_or_default();
                let abandoned = held.control.teach.map(|teach| teach.id);
                ended.push((owner, held.control.user_name, why, requests, abandoned));
            }
        }
        drop(state);
        let count = ended.len();
        for (owner, by, why, requests, abandoned) in ended {
            for request in requests {
                answer(
                    request,
                    TakeoverOutcome::Lapsed {
                        by: by.clone(),
                        why,
                    },
                );
            }
            self.publish(&owner, None, abandoned);
        }
        count
    }

    /// Ends lapsed control every few seconds.
    pub fn spawn_sweeper(&self) {
        let controls = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SWEEP_EVERY);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                let ended = controls.sweep_at(Instant::now());
                if ended > 0 {
                    tracing::debug!(ended, "control of computers lapsed");
                }
            }
        });
    }

    fn publish(
        &self,
        owner: &str,
        control: Option<ComputerControl>,
        abandoned_teach: Option<String>,
    ) {
        let change = ControlChange {
            agent_id: owner.to_owned(),
            control,
            abandoned_teach,
        };
        if self.changes.send(change).is_err() {
            // Nobody is listening, so there is nobody to tell.
        }
    }
}

fn answer(request: Request, outcome: TakeoverOutcome) {
    if request.answer.send(outcome).is_err() {
        tracing::debug!(request = %request.id, "the agent stopped waiting for a person");
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Role;

    fn person(id: &str) -> User {
        User {
            id: id.to_owned(),
            email: format!("{id}@example.com"),
            name: id.to_uppercase(),
            role: Role::Member,
            created_at: 0,
        }
    }

    #[test]
    fn one_person_at_a_time() {
        let controls = Controls::default();
        let (ann, bob) = (person("ann"), person("bob"));
        let taken = controls.take("agent", &ann, false).unwrap();
        assert_eq!(taken.user_name, "ANN");
        assert_eq!(
            controls.take("agent", &bob, true),
            Err(Taken(taken.clone()))
        );
        // Renewing keeps the same control.
        assert_eq!(controls.take("agent", &ann, true), Ok(taken));
        assert!(controls.input("agent", "ann"));
        assert!(!controls.input("agent", "bob"));
        assert!(!controls.release("agent", "bob", None));
        assert!(controls.release("agent", "ann", None));
        assert!(controls.holder("agent").is_none());
        assert!(!controls.input("agent", "ann"));
        assert!(controls.take("agent", &bob, false).is_ok());
    }

    #[test]
    fn handing_back_answers_requests() {
        let controls = Controls::default();
        let mut changes = controls.subscribe();
        let mut waiting = controls.request("agent", "agent", "q1");
        controls.take("agent", &person("ann"), true).unwrap();
        assert!(
            waiting.try_recv().is_err(),
            "still waiting while in control"
        );
        assert!(controls.release("agent", "ann", Some("Signed in.".into())));
        assert_eq!(
            waiting.try_recv().unwrap(),
            TakeoverOutcome::HandedBack {
                by: "ANN".into(),
                note: Some("Signed in.".into())
            }
        );
        assert!(changes.try_recv().unwrap().control.is_some());
        assert!(changes.try_recv().unwrap().control.is_none());
    }

    #[test]
    fn requests_are_answered_once_by_their_agent() {
        let controls = Controls::default();
        let mut waiting = controls.request("root", "child", "q1");
        assert!(!controls.resolve("root", "q1", TakeoverOutcome::TimedOut));
        assert!(controls.resolve(
            "child",
            "q1",
            TakeoverOutcome::Declined { by: "ANN".into() }
        ));
        assert!(!controls.resolve("child", "q1", TakeoverOutcome::TimedOut));
        assert_eq!(
            waiting.try_recv().unwrap(),
            TakeoverOutcome::Declined { by: "ANN".into() }
        );
    }

    #[test]
    fn control_lapses() {
        let controls = Controls::default();
        let start = Instant::now();
        let bob = person("bob");
        controls
            .take_at("closed", &person("ann"), true, start)
            .unwrap();
        let mut waiting = controls.request("closed", "closed", "q1");
        controls.take_at("idle", &bob, true, start).unwrap();
        assert_eq!(controls.sweep_at(start), 0);
        // Bob's page keeps renewing, but Bob does nothing.
        let mut now = start;
        while now + LEASE / 2 < start + IDLE {
            now += LEASE / 2;
            controls.take_at("idle", &bob, false, now).unwrap();
        }
        assert_eq!(controls.sweep_at(start + LEASE), 1, "Ann's page closed");
        assert!(matches!(
            waiting.try_recv().unwrap(),
            TakeoverOutcome::Lapsed {
                why: "they closed the screen",
                ..
            }
        ));
        assert!(controls.holder("idle").is_some());
        assert_eq!(controls.sweep_at(start + IDLE), 1, "Bob was idle");
        assert!(controls.holder("idle").is_none());
    }

    #[test]
    fn renewals_never_take_control() {
        let controls = Controls::default();
        let ann = person("ann");
        assert!(!controls.renew("agent", "ann", true));
        controls.take("agent", &ann, true).unwrap();
        assert!(controls.renew("agent", "ann", true));
        assert!(!controls.renew("agent", "bob", true));
        assert!(controls.release("agent", "ann", None));
        assert!(!controls.renew("agent", "ann", true));
        assert!(controls.holder("agent").is_none());
    }

    #[test]
    fn only_the_holder_finishes_a_takeover() {
        let controls = Controls::default();
        let (ann, bob) = (person("ann"), person("bob"));
        let mut first = controls.request("agent", "agent", "q1");
        let mut second = controls.request("agent", "agent", "q2");
        controls.take("agent", &ann, true).unwrap();
        assert!(matches!(
            controls.finish("agent", "agent", "q1", &bob, None),
            Err(Taken(_))
        ));
        assert!(first.try_recv().is_err());
        assert_eq!(
            controls.finish("agent", "agent", "q1", &ann, Some("ok".into())),
            Ok(true)
        );
        assert!(controls.holder("agent").is_none(), "finishing hands back");
        for waiting in [&mut first, &mut second] {
            assert_eq!(
                waiting.try_recv().unwrap(),
                TakeoverOutcome::HandedBack {
                    by: "ANN".into(),
                    note: Some("ok".into())
                }
            );
        }
        // Without a holder, finishing answers just that request.
        let mut third = controls.request("agent", "agent", "q3");
        let mut fourth = controls.request("agent", "agent", "q4");
        assert_eq!(
            controls.finish("agent", "agent", "q3", &bob, None),
            Ok(true)
        );
        assert!(third.try_recv().is_ok());
        assert!(fourth.try_recv().is_err());
        assert_eq!(
            controls.finish("agent", "agent", "q3", &bob, None),
            Ok(false)
        );
    }

    #[test]
    fn withdrawing_an_agents_requests() {
        let controls = Controls::default();
        let mut mine = controls.request("root", "child", "q1");
        let mut theirs = controls.request("root", "root", "q2");
        controls.cancel_agent("child");
        assert_eq!(mine.try_recv().unwrap(), TakeoverOutcome::Cancelled);
        assert!(theirs.try_recv().is_err());
    }

    #[tokio::test]
    async fn waiting_for_a_free_screen() {
        let controls = Controls::default();
        assert!(
            controls.wait_free("agent", Duration::ZERO).await,
            "free at once"
        );
        controls.take("agent", &person("ann"), true).unwrap();
        assert!(!controls.wait_free("agent", Duration::from_millis(20)).await);
        let waiting = {
            let controls = controls.clone();
            tokio::spawn(async move { controls.wait_free("agent", Duration::from_secs(10)).await })
        };
        tokio::task::yield_now().await;
        assert!(controls.release("agent", "ann", None));
        assert!(waiting.await.unwrap());
    }

    #[test]
    fn forgetting_answers_requests() {
        let controls = Controls::default();
        let mut waiting = controls.request("agent", "agent", "q1");
        controls.forget("agent", "the computer was deleted");
        assert!(matches!(
            waiting.try_recv().unwrap(),
            TakeoverOutcome::Lapsed {
                why: "the computer was deleted",
                ..
            }
        ));
    }

    #[test]
    fn teaching_needs_control_and_ends_with_it() {
        let controls = Controls::default();
        let ann = person("ann");
        assert_eq!(
            controls.start_teach("agent", "ann", "File the invoice".into()),
            Err(TeachRefused::NotInControl)
        );
        controls.take("agent", &ann, true).unwrap();
        assert_eq!(
            controls.start_teach("agent", "bob", "File the invoice".into()),
            Err(TeachRefused::NotInControl)
        );
        let session = controls
            .start_teach("agent", "ann", "File the invoice".into())
            .unwrap()
            .teach
            .unwrap();
        assert_eq!(session.outcome, "File the invoice");
        assert!(session.starting);
        // Nothing can be done with it until the recorder records.
        assert!(controls.recording("agent", "ann").is_none());
        assert!(controls.stop_teach("agent", "ann", None).is_none());
        assert!(!controls.started_teach("agent", "ann", "another"));
        assert!(controls.started_teach("agent", "ann", &session.id));
        assert_eq!(
            controls.start_teach("agent", "ann", "Again".into()),
            Err(TeachRefused::AlreadyTeaching)
        );
        assert!(!controls.pause_teach("agent", "bob", &session.id, true));
        assert!(!controls.pause_teach("agent", "ann", "another", true));
        assert!(controls.pause_teach("agent", "ann", &session.id, true));
        assert!(controls.holder("agent").unwrap().teach.unwrap().paused);

        // Stopping keeps the session, so nobody starts another, until it finishes.
        let mut changes = controls.subscribe();
        assert!(
            controls
                .stop_teach("agent", "ann", Some("another"))
                .is_none()
        );
        let stopped = controls
            .stop_teach("agent", "ann", Some(&session.id))
            .unwrap();
        assert!(stopped.stopping && stopped.id == session.id);
        assert!(controls.stop_teach("agent", "ann", None).is_none());
        assert!(controls.recording("agent", "ann").is_none());
        assert!(!controls.pause_teach("agent", "ann", &session.id, false));
        assert_eq!(
            controls.start_teach("agent", "ann", "Again".into()),
            Err(TeachRefused::AlreadyTeaching)
        );
        assert!(!controls.finish_teach("agent", "ann", "another"));
        assert!(controls.finish_teach("agent", "ann", &session.id));
        assert!(controls.holder("agent").is_none());
        assert!(changes.try_recv().unwrap().abandoned_teach.is_none());
        assert!(changes.try_recv().unwrap().abandoned_teach.is_none());

        // Control that ends before the session finishes gives up its recording, by id.
        controls.take("agent", &ann, true).unwrap();
        let session = controls
            .start_teach("agent", "ann", "File the invoice".into())
            .unwrap()
            .teach
            .unwrap();
        assert!(controls.started_teach("agent", "ann", &session.id));
        assert!(controls.stop_teach("agent", "ann", None).is_some());
        let mut changes = controls.subscribe();
        assert!(controls.release("agent", "ann", None));
        let change = changes.try_recv().unwrap();
        assert!(change.control.is_none());
        assert_eq!(change.abandoned_teach, Some(session.id.clone()));
        assert!(!controls.finish_teach("agent", "ann", &session.id));
    }
}
