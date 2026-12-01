//! The status of every agent as a [Durable Streams](https://durablestreams.com) stream, read per
//! space.
//!
//! Statuses are live state: every agent starts over with the server, so they live in memory only.
//! Each change gets the next position; the log keeps only the latest item of each agent, so a read
//! after an offset returns, for each agent that changed since, where it is now (or that it was
//! deleted), not every change it went through.
//!
//! Offsets start with when this server started, so a reader holding one from another run (the log
//! it points into is gone) is told so (`410`) and starts over: it refetches the agents and reads
//! from `-1`, which returns the status of every agent of the space.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::watch;
use tokio::time::Instant;
use utoipa::ToSchema;

use super::stream::{Gone, Offset, Read, Source, gone};
use super::{AgentStatus, Supervisor};
use crate::error::ApiResult;

/// An item of the stream of a space's agents.
#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentStatusItem {
    /// The agent's status now.
    Status {
        agent_id: String,
        status: Box<AgentStatus>,
    },
    /// The agent was deleted.
    Removed { agent_id: String },
}

impl AgentStatusItem {
    fn json(&self) -> Arc<str> {
        serde_json::to_string(self)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "unserializable status item");
                "{}".into()
            })
            .into()
    }
}

#[derive(Debug)]
struct Entry {
    seq: i64,
    item: Arc<str>,
    /// The agent's space, for removals: the agent is gone from the database by then.
    space: Option<Arc<str>>,
}

#[derive(Debug, Default)]
struct Latest {
    /// The position of the last change, 0 when there is none.
    head: i64,
    by_agent: HashMap<String, Entry>,
}

/// The latest status item of every agent, at the position of its last change.
#[derive(Debug)]
pub struct StatusLog {
    /// When this server started, in epoch milliseconds: the first part of its offsets.
    run: i64,
    latest: Mutex<Latest>,
    head: watch::Sender<i64>,
}

/// Digits of each part of an offset.
const PART: usize = 16;

/// What [`StatusLog::parse`] makes of an offset.
#[derive(Debug, PartialEq, Eq)]
pub enum ParsedOffset {
    Offset(Offset),
    /// One this server never gave out: another run's.
    Gone,
    /// Not an offset.
    Invalid,
}

impl StatusLog {
    /// An empty log whose offsets start with `run`, when the server started.
    #[must_use]
    pub fn new(run: i64) -> Self {
        Self {
            run,
            latest: Mutex::default(),
            head: watch::Sender::new(0),
        }
    }

    /// The offset of position `seq`: the run, then the position, both zero-padded so offsets sort
    /// as text, across runs too.
    #[must_use]
    pub fn offset(&self, seq: i64) -> String {
        format!("{:0PART$}{seq:0PART$}", self.run)
    }

    /// Reads an `offset` query parameter.
    #[must_use]
    pub fn parse(&self, offset: Option<&str>) -> ParsedOffset {
        let offset = match offset {
            None | Some("-1") => return ParsedOffset::Offset(Offset::Start),
            Some("now") => return ParsedOffset::Offset(Offset::Now),
            Some(offset) => offset,
        };
        if offset.len() != 2 * PART || !offset.bytes().all(|b| b.is_ascii_digit()) {
            return ParsedOffset::Invalid;
        }
        let (run, seq) = offset.split_at(PART);
        match (run.parse::<i64>(), seq.parse::<i64>()) {
            (Ok(run), Ok(seq)) if run == self.run => ParsedOffset::Offset(Offset::After(seq)),
            (Ok(_), Ok(_)) => ParsedOffset::Gone,
            _ => ParsedOffset::Invalid,
        }
    }

    /// The position of the last change.
    #[must_use]
    pub fn head(&self) -> i64 {
        lock(&self.latest).head
    }

    /// The agent's status changed. Nothing changes a deleted agent's status any more.
    pub fn status(&self, agent_id: &str, status: &AgentStatus) {
        let item = AgentStatusItem::Status {
            agent_id: agent_id.to_owned(),
            status: Box::new(status.clone()),
        };
        self.record(agent_id, item.json(), None, false);
    }

    /// The agent, of `space_id`, was deleted.
    pub fn removed(&self, agent_id: &str, space_id: &str) {
        let item = AgentStatusItem::Removed {
            agent_id: agent_id.to_owned(),
        };
        self.record(agent_id, item.json(), Some(space_id.into()), true);
    }

    fn record(&self, agent_id: &str, item: Arc<str>, space: Option<Arc<str>>, removal: bool) {
        let seq = {
            let mut latest = lock(&self.latest);
            // A late status of a deleted agent (its process stopping) would bring it back.
            if !removal
                && latest
                    .by_agent
                    .get(agent_id)
                    .is_some_and(|entry| entry.space.is_some())
            {
                return;
            }
            latest.head += 1;
            let seq = latest.head;
            latest
                .by_agent
                .insert(agent_id.to_owned(), Entry { seq, item, space });
            seq
        };
        self.publish(seq);
    }

    /// Wakes readers waiting past positions before `seq`. Writers publish after letting go of the
    /// log, so they may publish out of order: the head only ever moves forward.
    fn publish(&self, seq: i64) {
        self.head.send_if_modified(|head| {
            let newer = seq > *head;
            if newer {
                *head = seq;
            }
            newer
        });
    }

    /// The latest item of each agent that changed after `after`, in the order of those changes,
    /// with its agent and, for removals, space; and the position they go up to.
    ///
    /// # Errors
    ///
    /// When `after` is past the end of the log.
    #[expect(
        clippy::type_complexity,
        reason = "a private read, taken apart at once by its one caller"
    )]
    fn since(&self, after: i64) -> Result<(Vec<(String, Arc<str>, Option<Arc<str>>)>, i64), Gone> {
        let latest = lock(&self.latest);
        if after > latest.head {
            return Err(Gone);
        }
        let mut changed: Vec<(i64, String, Arc<str>, Option<Arc<str>>)> = latest
            .by_agent
            .iter()
            .filter(|(_, entry)| entry.seq > after)
            .map(|(agent, entry)| {
                (
                    entry.seq,
                    agent.clone(),
                    Arc::clone(&entry.item),
                    entry.space.clone(),
                )
            })
            .collect();
        let head = latest.head;
        drop(latest);
        changed.sort_unstable_by_key(|(seq, ..)| *seq);
        Ok((
            changed
                .into_iter()
                .map(|(_, agent, item, space)| (agent, item, space))
                .collect(),
            head,
        ))
    }

    async fn wait_past(&self, after: i64, deadline: Instant) -> bool {
        let mut head = self.head.subscribe();
        matches!(
            tokio::time::timeout_at(deadline, head.wait_for(|head| *head > after)).await,
            Ok(Ok(_))
        )
    }
}

/// The statuses of one space's agents, sub-agents included, for one reader.
#[derive(Debug)]
pub struct SpaceStatuses {
    agents: Supervisor,
    space_id: String,
    /// Whether each agent seen so far is in the space. Agents created later are looked up once.
    mine: Mutex<HashMap<String, bool>>,
}

impl SpaceStatuses {
    #[must_use]
    pub fn new(agents: Supervisor, space_id: String) -> Self {
        Self {
            agents,
            space_id,
            mine: Mutex::default(),
        }
    }

    async fn is_mine(&self, agent_id: &str) -> ApiResult<bool> {
        let known = lock(&self.mine).get(agent_id).copied();
        if let Some(mine) = known {
            return Ok(mine);
        }
        let agent = super::get(self.agents.db(), agent_id).await?;
        let mine = agent.is_some_and(|agent| agent.space_id == self.space_id);
        lock(&self.mine).insert(agent_id.to_owned(), mine);
        Ok(mine)
    }
}

impl Source for SpaceStatuses {
    async fn read(&self, from: Offset) -> ApiResult<Read> {
        let log = self.agents.statuses();
        let after = match from {
            Offset::Start => {
                // Taken first: what changes while the agents are read comes again after it.
                let next = log.head();
                let ids = super::all_ids(self.agents.db(), &self.space_id).await?;
                let events = ids
                    .iter()
                    .map(|id| {
                        AgentStatusItem::Status {
                            agent_id: id.clone(),
                            status: Box::new(self.agents.status(id)),
                        }
                        .json()
                    })
                    .collect();
                lock(&self.mine).extend(ids.into_iter().map(|id| (id, true)));
                return Ok(Read { events, next });
            }
            // Nothing yet, as of one moment: reading what changed since would move the offset past
            // changes the response leaves out.
            Offset::Now => {
                return Ok(Read {
                    events: Vec::new(),
                    next: log.head(),
                });
            }
            Offset::After(after) => after,
        };
        let (changed, next) = log.since(after).map_err(gone)?;
        let mut events = Vec::with_capacity(changed.len());
        for (agent, item, space) in changed {
            let mine = match space {
                Some(space) => *space == *self.space_id,
                None => self.is_mine(&agent).await?,
            };
            if mine {
                events.push(item);
            }
        }
        Ok(Read { events, next })
    }

    async fn wait_past(&self, after: i64, deadline: Instant) -> bool {
        self.agents.statuses().wait_past(after, deadline).await
    }

    fn offset(&self, seq: i64) -> String {
        self.agents.statuses().offset(seq)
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

    fn agent(log: &StatusLog, id: &str, busy: bool) {
        log.status(
            id,
            &AgentStatus {
                busy,
                ..AgentStatus::default()
            },
        );
    }

    fn items(log: &StatusLog, after: i64) -> Vec<serde_json::Value> {
        log.since(after)
            .unwrap()
            .0
            .iter()
            .map(|(_, item, _)| serde_json::from_str(item).unwrap())
            .collect()
    }

    #[test]
    fn a_read_returns_each_agent_once_as_it_is_now() {
        let log = StatusLog::new(7);
        agent(&log, "a", true);
        agent(&log, "b", true);
        agent(&log, "a", false);
        assert_eq!(log.head(), 3);
        let read = items(&log, 0);
        // `b` changed before `a` last did.
        assert_eq!(read.len(), 2);
        assert_eq!(read[0]["agent_id"], "b");
        assert_eq!(read[1]["agent_id"], "a");
        assert_eq!(read[1]["status"]["busy"], false);
        assert_eq!(read[1]["type"], "status");
        // Only what changed after the offset.
        let read = items(&log, 2);
        assert_eq!(read.len(), 1);
        assert_eq!(read[0]["agent_id"], "a");
        assert_eq!(items(&log, 3), Vec::<serde_json::Value>::new());
        assert_eq!(log.since(4), Err(Gone));
    }

    #[test]
    fn a_deleted_agent_stays_deleted() {
        let log = StatusLog::new(7);
        agent(&log, "a", true);
        log.removed("a", "s1");
        // Its process stopping after it was deleted.
        agent(&log, "a", false);
        assert_eq!(log.head(), 2);
        let (read, _) = log.since(0).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].2.as_deref(), Some("s1"));
        let item: serde_json::Value = serde_json::from_str(&read[0].1).unwrap();
        assert_eq!(
            item,
            serde_json::json!({"type": "removed", "agent_id": "a"})
        );
    }

    #[test]
    fn offsets_belong_to_one_run_and_sort_as_text() {
        let log = StatusLog::new(1_700_000_000_000);
        let offset = log.offset(42);
        assert_eq!(offset.len(), 32);
        assert!(log.offset(9) < log.offset(10));
        assert!(
            offset < StatusLog::new(1_700_000_000_001).offset(1),
            "a later run sorts after"
        );
        assert_eq!(
            log.parse(Some(&offset)),
            ParsedOffset::Offset(Offset::After(42))
        );
        assert_eq!(log.parse(None), ParsedOffset::Offset(Offset::Start));
        assert_eq!(log.parse(Some("-1")), ParsedOffset::Offset(Offset::Start));
        assert_eq!(log.parse(Some("now")), ParsedOffset::Offset(Offset::Now));
        let other_run = StatusLog::new(1_600_000_000_000).offset(42);
        assert_eq!(log.parse(Some(&other_run)), ParsedOffset::Gone);
        for bad in [
            "",
            "-2",
            "42",
            &format!("{:020}", 42),
            &format!("{offset}0"),
            "a".repeat(32).as_str(),
        ] {
            assert_eq!(log.parse(Some(bad)), ParsedOffset::Invalid, "{bad}");
        }
    }

    #[test]
    fn the_head_never_moves_back_for_a_writer_that_publishes_late() {
        let log = StatusLog::new(7);
        agent(&log, "a", true);
        agent(&log, "b", true);
        // The writer of position 1 publishes after the writer of position 2.
        log.publish(1);
        assert_eq!(*log.head.borrow(), 2);
    }

    #[tokio::test]
    async fn waits_for_the_next_change() {
        let log = Arc::new(StatusLog::new(7));
        let soon = Instant::now() + std::time::Duration::from_millis(50);
        assert!(!log.wait_past(0, soon).await, "nothing changed");
        let waiting = {
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                log.wait_past(0, Instant::now() + std::time::Duration::from_secs(5))
                    .await
            })
        };
        tokio::task::yield_now().await;
        agent(&log, "a", true);
        assert!(waiting.await.unwrap());
    }
}
