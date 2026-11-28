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
}

/// Control of the computer owned by `agent_id` changed: `control` is who has it now, if anyone.
#[derive(Debug, Clone)]
pub struct ControlChange {
    pub agent_id: String,
    pub control: Option<ComputerControl>,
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
        self.publish(owner, Some(control.clone()));
        Ok(control)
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
        let outcome = TakeoverOutcome::HandedBack {
            by: held.control.user_name,
            note,
        };
        for request in requests {
            answer(request, outcome.clone());
        }
        self.publish(owner, None);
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
        let (released, requests) = match state.held.get(owner) {
            Some(held) if held.control.user_id != user.id => {
                return Err(Taken(held.control.clone()));
            }
            // A stale answer changes nothing, control included.
            _ if !open => return Ok(false),
            Some(_) => {
                state.held.remove(owner);
                (true, state.requests.remove(owner).unwrap_or_default())
            }
            None => {
                let open = state.requests.entry(owner.to_owned()).or_default();
                let Some(index) = open
                    .iter()
                    .position(|request| request.id == id && request.agent_id == agent_id)
                else {
                    return Ok(false);
                };
                (false, vec![open.swap_remove(index)])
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
        if released {
            self.publish(owner, None);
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
        if held.is_some() {
            self.publish(owner, None);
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
                ended.push((owner, held.control.user_name, why, requests));
            }
        }
        drop(state);
        let count = ended.len();
        for (owner, by, why, requests) in ended {
            for request in requests {
                answer(
                    request,
                    TakeoverOutcome::Lapsed {
                        by: by.clone(),
                        why,
                    },
                );
            }
            self.publish(&owner, None);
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

    fn publish(&self, owner: &str, control: Option<ComputerControl>) {
        let change = ControlChange {
            agent_id: owner.to_owned(),
            control,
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
}
