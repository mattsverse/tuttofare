//! An agent's conversation as a [Durable Streams](https://durablestreams.com) stream.
//!
//! The AG-UI events of [`super::agui`] are kept in a log, each at an offset, so a reader resumes
//! where it left off after a reconnect, a sleep or a server restart instead of starting over.
//!
//! Every `MESSAGES_SNAPSHOT` compacts the log: it stands for everything before it, so the events
//! before it are dropped. A reader from the start gets it, followed by its catch-up (the run open
//! at that moment, or the questions waiting for an answer), then the events after it. A reader
//! that had read up to just before the snapshot followed those events live and gets the snapshot
//! alone. An offset older than that is gone (`410`): the events it missed may have ended runs or
//! questions it still follows, which no snapshot says, so it drops what it follows and starts over.
//!
//! The log lives in memory and is written behind to the database ([`Writer`]), from which the
//! server loads it on start ([`load`]). A server that stopped without ending its runs (it crashed)
//! ends them first ([`Log::abandoned`]), so readers that followed them do not wait for ever.

mod http;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use sqlx::Row;
use tokio::sync::{mpsc, oneshot};

use crate::db::Db;

pub use http::{Live, Source, gone, respond};

/// Where a read starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offset {
    /// The beginning of the stream (`-1`, or no offset).
    Start,
    /// The end of the stream (`now`): only what comes next.
    Now,
    /// After the event at this position.
    After(i64),
}

impl Offset {
    /// Reads an `offset` query parameter. `None` when it is not one.
    #[must_use]
    pub fn parse(offset: Option<&str>) -> Option<Self> {
        match offset {
            None | Some("-1") => Some(Self::Start),
            Some("now") => Some(Self::Now),
            Some(offset) if !offset.is_empty() && offset.bytes().all(|b| b.is_ascii_digit()) => {
                offset.parse().ok().map(Self::After)
            }
            Some(_) => None,
        }
    }
}

/// The offset of the position `seq`: zero-padded, so offsets sort as text.
#[must_use]
pub fn offset(seq: i64) -> String {
    format!("{seq:020}")
}

/// What a read returns.
#[derive(Debug, PartialEq, Eq)]
pub struct Read {
    /// Events as JSON, in order.
    pub events: Vec<Arc<str>>,
    /// The position of the last event of the stream; the offset to read after next.
    pub next: i64,
}

/// The read asked for an offset the stream no longer has: older than the latest snapshot, or past
/// the end (the server's data was reset, say). The reader starts over.
#[derive(Debug, PartialEq, Eq)]
pub struct Gone;

#[derive(Debug, Clone)]
struct Base {
    seq: i64,
    snapshot: Arc<str>,
    catch_up: Vec<Arc<str>>,
}

/// An appended event, waiting to be saved: position, event, and its catch-up for a snapshot.
type Pending = (i64, Arc<str>, Option<Vec<Arc<str>>>);

#[derive(Debug, Default)]
pub struct Log {
    /// The position of the last event appended, 0 when there is none.
    head: i64,
    /// The position of the last event saved, which readers see up to. An offset is only given out
    /// once its event is saved, so a crash never takes back an offset a reader has.
    saved: i64,
    /// The latest saved snapshot.
    base: Option<Base>,
    /// The saved events after it, by position.
    tail: Vec<(i64, Arc<str>)>,
    /// Events appended and not saved yet, in order.
    pending: Vec<Pending>,
}

impl Log {
    /// The position of the last event appended.
    #[must_use]
    pub const fn head(&self) -> i64 {
        self.head
    }

    /// The position of the last event saved: the end of the stream for readers.
    #[must_use]
    pub const fn saved(&self) -> i64 {
        self.saved
    }

    /// Adds `event` at the next position, which it returns; readers see it once it is saved
    /// ([`Self::saved_up_to`]). `catch_up` makes it the snapshot that stands for everything before
    /// it, followed by `catch_up` for readers starting with it.
    pub fn append(&mut self, event: Arc<str>, catch_up: Option<Vec<Arc<str>>>) -> i64 {
        self.head += 1;
        self.pending.push((self.head, event, catch_up));
        self.head
    }

    /// The events up to `seq` are saved: readers see them.
    pub fn saved_up_to(&mut self, seq: i64) {
        let count = self
            .pending
            .partition_point(|(pending, _, _)| *pending <= seq);
        for (seq, event, catch_up) in self.pending.drain(..count) {
            if let Some(catch_up) = catch_up {
                self.base = Some(Base {
                    seq,
                    snapshot: event,
                    catch_up,
                });
                self.tail.clear();
            } else {
                self.tail.push((seq, event));
            }
            self.saved = seq;
        }
    }

    /// The events after `from`, up to the end of the stream.
    ///
    /// # Errors
    ///
    /// When `from` is older than the latest snapshot, or past the end of the stream.
    pub fn read(&self, from: Offset) -> Result<Read, Gone> {
        let after = match from {
            Offset::Start => -1,
            Offset::Now => self.saved,
            Offset::After(after) if after > self.saved => return Err(Gone),
            Offset::After(after) => after,
        };
        let mut events = Vec::new();
        if let Some(base) = self.base.as_ref().filter(|base| after < base.seq) {
            if from == Offset::Start {
                events.push(Arc::clone(&base.snapshot));
                events.extend(base.catch_up.iter().cloned());
            } else if after == base.seq - 1 {
                // It followed everything before the snapshot as it happened.
                events.push(Arc::clone(&base.snapshot));
            } else {
                return Err(Gone);
            }
        }
        events.extend(
            self.tail
                .iter()
                .filter(|(seq, _)| *seq > after)
                .map(|(_, event)| Arc::clone(event)),
        );
        Ok(Read {
            events,
            next: self.saved,
        })
    }

    /// The runs the log leaves open or paused on a question: those of a server that stopped
    /// without ending them. Nothing will, so the next server does.
    #[must_use]
    pub fn abandoned(&self) -> Vec<String> {
        let events = self
            .base
            .iter()
            .flat_map(|base| base.catch_up.iter())
            .chain(self.tail.iter().map(|(_, event)| event));
        let mut open: Vec<String> = Vec::new();
        for event in events {
            let Ok(Lifecycle {
                kind,
                run_id: Some(run),
                outcome,
            }) = serde_json::from_str(event)
            else {
                continue;
            };
            let paused = outcome.is_some_and(|outcome| outcome.kind == "interrupt");
            match kind.as_str() {
                "RUN_FINISHED" if !paused => open.retain(|open| *open != run),
                "RUN_STARTED" | "RUN_FINISHED" if !open.contains(&run) => open.push(run),
                _ => {}
            }
        }
        open
    }
}

/// What [`Log::abandoned`] reads of an event.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lifecycle {
    #[serde(rename = "type")]
    kind: String,
    run_id: Option<String>,
    outcome: Option<Outcome>,
}

#[derive(Deserialize)]
struct Outcome {
    #[serde(rename = "type")]
    kind: String,
}

/// `event` as JSON.
#[must_use]
pub fn json(event: &ag_ui::Event) -> Arc<str> {
    serde_json::to_string(event)
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "unserializable AG-UI event");
            "{}".into()
        })
        .into()
}

/// An event on its way to the database.
#[derive(Debug)]
pub struct Append {
    pub agent_id: String,
    pub seq: i64,
    pub event: Arc<str>,
    /// For snapshots: their catch-up, as a JSON array.
    pub catch_up: Option<String>,
}

impl Append {
    const fn snapshot(&self) -> bool {
        self.catch_up.is_some()
    }
}

#[derive(Debug)]
enum Write {
    Append(Append),
    /// Answered once everything sent before it is written.
    Flush(oneshot::Sender<()>),
}

/// Writes appended events to the database in the background, in order, in batches. A batch that
/// fails is tried again, with the events sent since, until it is written: the database never
/// skips an event.
#[derive(Debug, Clone)]
pub struct Writer {
    tx: mpsc::UnboundedSender<Write>,
}

/// How long the writer waits before trying a failed batch again, at first and at most.
const RETRY_FIRST: Duration = Duration::from_millis(200);
const RETRY_MAX: Duration = Duration::from_secs(5);

impl Writer {
    /// Starts writing to `db`; needs a Tokio runtime. Each batch written comes out of the
    /// receiver as the position of the last event saved for each agent in it.
    #[must_use]
    pub fn spawn(db: Db) -> (Self, mpsc::UnboundedReceiver<Vec<(String, i64)>>) {
        let (saved_tx, saved_rx) = mpsc::unbounded_channel();
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut pending: Vec<Append> = Vec::new();
            let mut flushes: Vec<oneshot::Sender<()>> = Vec::new();
            let mut retry = RETRY_FIRST;
            let mut received = Vec::new();
            loop {
                if pending.is_empty() && flushes.is_empty() {
                    // Nothing waiting: sleep until something comes.
                    if rx.recv_many(&mut received, usize::MAX).await == 0 {
                        return;
                    }
                }
                while let Ok(write) = rx.try_recv() {
                    received.push(write);
                }
                for write in std::mem::take(&mut received) {
                    match write {
                        Write::Append(append) => pending.push(append),
                        Write::Flush(done) => flushes.push(done),
                    }
                }
                compact(&mut pending);
                if !pending.is_empty() {
                    if let Err(error) = save(&db, &pending).await {
                        tracing::warn!(%error, count = pending.len(), "could not save agent events; retrying");
                        tokio::time::sleep(retry).await;
                        retry = (retry * 2).min(RETRY_MAX);
                        continue;
                    }
                    let mut saved: HashMap<String, i64> = HashMap::new();
                    for append in std::mem::take(&mut pending) {
                        let seq = saved.entry(append.agent_id).or_insert(append.seq);
                        *seq = (*seq).max(append.seq);
                    }
                    if saved_tx.send(saved.into_iter().collect()).is_err() {
                        tracing::debug!("nobody follows saved agent events");
                    }
                    retry = RETRY_FIRST;
                }
                for done in std::mem::take(&mut flushes) {
                    if done.send(()).is_err() {
                        tracing::debug!("a flush stopped waiting");
                    }
                }
            }
        });
        (Self { tx }, saved_rx)
    }

    pub fn append(&self, append: Append) {
        if self.tx.send(Write::Append(append)).is_err() {
            tracing::warn!("agent events writer stopped");
        }
    }

    /// Waits until every event appended so far is written. Whether they were, within `timeout`.
    pub async fn flush(&self, timeout: Duration) -> bool {
        let (done, written) = oneshot::channel();
        if self.tx.send(Write::Flush(done)).is_err() {
            return false;
        }
        matches!(tokio::time::timeout(timeout, written).await, Ok(Ok(())))
    }
}

/// Drops the events waiting to be written that a later snapshot of the same agent replaces: it
/// deletes them anyway. So what waits stays about the size of the agents' logs, however long the
/// database is away.
fn compact(pending: &mut Vec<Append>) {
    let mut latest: HashMap<&str, i64> = HashMap::new();
    for append in pending.iter().filter(|append| append.snapshot()) {
        let seq = latest.entry(append.agent_id.as_str()).or_insert(append.seq);
        *seq = (*seq).max(append.seq);
    }
    if latest.is_empty() {
        return;
    }
    let latest: HashMap<String, i64> = latest
        .into_iter()
        .map(|(agent, seq)| (agent.to_owned(), seq))
        .collect();
    pending.retain(|append| {
        latest
            .get(&append.agent_id)
            .is_none_or(|snapshot| append.seq >= *snapshot)
    });
}

async fn save(db: &Db, appends: &[Append]) -> Result<(), sqlx::Error> {
    let mut tx = db.pool().begin().await?;
    for append in appends {
        // A deleted agent's events are dropped rather than failing the whole batch.
        sqlx::query(
            "INSERT INTO agent_events (agent_id, seq, event, catch_up) \
             SELECT $1, $2, $3, $4 WHERE EXISTS (SELECT 1 FROM agents WHERE id = $1) \
             ON CONFLICT (agent_id, seq) DO NOTHING",
        )
        .bind(&append.agent_id)
        .bind(append.seq)
        .bind(&*append.event)
        .bind(append.catch_up.as_deref())
        .execute(&mut *tx)
        .await?;
        if append.snapshot() {
            sqlx::query("DELETE FROM agent_events WHERE agent_id = $1 AND seq < $2")
                .bind(&append.agent_id)
                .bind(append.seq)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await
}

/// Every agent's log, as the database has it.
///
/// # Errors
///
/// When the database cannot be read.
pub async fn load(db: &Db) -> Result<HashMap<String, Log>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT agent_id, seq, event, catch_up FROM agent_events ORDER BY agent_id, seq",
    )
    .fetch_all(db.pool())
    .await?;
    let mut logs: HashMap<String, Log> = HashMap::new();
    for row in rows {
        let agent_id: String = row.try_get("agent_id")?;
        let seq: i64 = row.try_get("seq")?;
        let event: String = row.try_get("event")?;
        let catch_up: Option<String> = row.try_get("catch_up")?;
        let log = logs.entry(agent_id).or_default();
        log.head = seq - 1;
        log.append(
            event.into(),
            catch_up.map(|catch_up| parse_events(&catch_up)),
        );
        log.saved_up_to(seq);
    }
    Ok(logs)
}

/// A JSON array of events, each kept as its own JSON text.
fn parse_events(array: &str) -> Vec<Arc<str>> {
    serde_json::from_str::<Vec<Box<serde_json::value::RawValue>>>(array).map_or_else(
        |error| {
            tracing::warn!(%error, "unreadable snapshot catch-up");
            Vec::new()
        },
        |events| events.iter().map(|event| event.get().into()).collect(),
    )
}

/// `events` as one JSON array.
#[must_use]
pub fn json_array(events: &[Arc<str>]) -> String {
    let mut out =
        String::with_capacity(events.iter().map(|event| event.len() + 1).sum::<usize>() + 2);
    out.push('[');
    for (index, event) in events.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(event);
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(read: &Read) -> Vec<&str> {
        read.events.iter().map(|event| &**event).collect()
    }

    fn log() -> Log {
        let mut log = Log::default();
        log.append("a".into(), None);
        log.append("b".into(), None);
        log.append("snap".into(), Some(vec!["run".into()]));
        log.append("c".into(), None);
        log.saved_up_to(log.head());
        log
    }

    #[test]
    fn readers_see_events_once_they_are_saved() {
        let mut log = log();
        log.append("d".into(), None);
        log.append("snap-2".into(), Some(Vec::new()));
        // Not saved: a crash could take them back, so nobody gets their offsets yet.
        assert_eq!(events(&log.read(Offset::After(4)).unwrap()), [""; 0]);
        assert_eq!(log.read(Offset::After(5)), Err(Gone));
        assert_eq!(log.read(Offset::Now).unwrap().next, 4);
        log.saved_up_to(5);
        assert_eq!(events(&log.read(Offset::After(4)).unwrap()), ["d"]);
        assert_eq!(
            events(&log.read(Offset::Start).unwrap()),
            ["snap", "run", "c", "d"]
        );
        log.saved_up_to(6);
        assert_eq!(events(&log.read(Offset::Start).unwrap()), ["snap-2"]);
        assert_eq!(log.read(Offset::After(4)), Err(Gone));
        assert_eq!(log.head(), 6);
    }

    #[test]
    fn parses_offsets() {
        assert_eq!(Offset::parse(None), Some(Offset::Start));
        assert_eq!(Offset::parse(Some("-1")), Some(Offset::Start));
        assert_eq!(Offset::parse(Some("now")), Some(Offset::Now));
        assert_eq!(Offset::parse(Some(&offset(42))), Some(Offset::After(42)));
        for bad in ["", "-2", "4a", "1,2", "99999999999999999999999"] {
            assert_eq!(Offset::parse(Some(bad)), None, "{bad}");
        }
        assert!(offset(9) < offset(10), "offsets sort as text");
    }

    #[test]
    fn readers_from_the_start_get_the_snapshot_and_its_catch_up() {
        let read = log().read(Offset::Start).unwrap();
        assert_eq!(events(&read), ["snap", "run", "c"]);
        assert_eq!(read.next, 4);
    }

    #[test]
    fn readers_that_followed_live_get_only_what_they_missed() {
        let log = log();
        assert_eq!(events(&log.read(Offset::After(2)).unwrap()), ["snap", "c"]);
        assert_eq!(events(&log.read(Offset::After(3)).unwrap()), ["c"]);
        let caught_up = log.read(Offset::After(4)).unwrap();
        assert_eq!(events(&caught_up), [""; 0]);
        assert_eq!(caught_up.next, 4);
        assert_eq!(events(&log.read(Offset::Now).unwrap()), [""; 0]);
    }

    #[test]
    fn offsets_the_snapshot_replaced_or_never_given_are_gone() {
        assert_eq!(log().read(Offset::After(1)), Err(Gone));
        assert_eq!(log().read(Offset::After(0)), Err(Gone));
        assert_eq!(log().read(Offset::After(5)), Err(Gone));
        assert_eq!(Log::default().read(Offset::After(1)), Err(Gone));
        let empty = Log::default().read(Offset::Start).unwrap();
        assert_eq!(events(&empty), [""; 0]);
        assert_eq!(empty.next, 0);
    }

    #[test]
    fn finds_runs_left_open_or_paused() {
        let started = |run: &str| format!(r#"{{"type":"RUN_STARTED","runId":"{run}"}}"#);
        let finished = |run: &str, outcome: &str| {
            format!(r#"{{"type":"RUN_FINISHED","runId":"{run}","outcome":{{"type":"{outcome}"}}}}"#)
        };
        let mut log = Log::default();
        // The run open when the snapshot was taken, which ended after it.
        log.append("snap".into(), Some(vec![started("a").into()]));
        log.append(finished("a", "success").into(), None);
        // A run paused on a question, and one still going.
        log.append(started("b").into(), None);
        log.append(finished("b", "interrupt").into(), None);
        log.append(started("c").into(), None);
        log.append(r#"{"type":"TEXT_MESSAGE_CONTENT"}"#.into(), None);
        log.saved_up_to(log.head());
        assert_eq!(log.abandoned(), ["b", "c"]);
        log.append(finished("b", "success").into(), None);
        log.append(finished("c", "success").into(), None);
        log.saved_up_to(log.head());
        assert_eq!(log.abandoned(), Vec::<String>::new());
    }

    #[test]
    fn joins_events_into_an_array() {
        assert_eq!(json_array(&[]), "[]");
        assert_eq!(json_array(&["{}".into(), "1".into()]), "[{},1]");
    }

    fn append(agent: &str, seq: i64, snapshot: bool) -> Append {
        Append {
            agent_id: agent.into(),
            seq,
            event: "{}".into(),
            catch_up: snapshot.then(|| "[]".into()),
        }
    }

    #[test]
    fn writes_waiting_behind_a_snapshot_are_dropped() {
        let mut pending = vec![
            append("a", 1, false),
            append("b", 1, false),
            append("a", 2, true),
            append("a", 3, false),
        ];
        compact(&mut pending);
        let left: Vec<(&str, i64)> = pending
            .iter()
            .map(|append| (append.agent_id.as_str(), append.seq))
            .collect();
        assert_eq!(left, [("b", 1), ("a", 2), ("a", 3)]);
    }

    /// A database with one agent, `a1`.
    async fn database(dir: &std::path::Path) -> Db {
        let db = Db::connect(&format!("sqlite://{}", dir.join("db.sqlite").display()))
            .await
            .unwrap();
        db.migrate().await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO spaces (id, name, created_at, updated_at) VALUES ('s1', 'S', 0, 0); \
             INSERT INTO agents (id, space_id, name, model, instructions, desired_state, \
             created_at, updated_at) VALUES ('a1', 's1', 'A', 'm', '', 'stopped', 0, 0);",
        )
        .execute(db.pool())
        .await
        .unwrap();
        db
    }

    #[tokio::test]
    async fn the_writer_retries_until_the_database_takes_every_event() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path()).await;
        let (writer, mut saved) = Writer::spawn(db.clone());
        let mut log = Log::default();
        let write = |log: &mut Log, event: &str, catch_up: Option<&str>| {
            let seq = log.append(event.into(), catch_up.map(|event| vec![event.into()]));
            writer.append(Append {
                agent_id: "a1".into(),
                seq,
                event: event.into(),
                catch_up: catch_up.map(|event| format!("[{event}]")),
            });
        };
        write(&mut log, "1", None);
        assert!(writer.flush(Duration::from_secs(5)).await);

        // The database refuses writes for a while.
        sqlx::raw_sql("ALTER TABLE agent_events RENAME TO away")
            .execute(db.pool())
            .await
            .unwrap();
        write(&mut log, "2", None);
        write(&mut log, "3", None);
        assert!(
            !writer.flush(Duration::from_millis(300)).await,
            "not written yet"
        );
        sqlx::raw_sql("ALTER TABLE away RENAME TO agent_events")
            .execute(db.pool())
            .await
            .unwrap();
        assert!(writer.flush(Duration::from_secs(10)).await);
        // It says what it saved, so readers get to see it.
        let mut reported = Vec::new();
        while let Ok(batch) = saved.try_recv() {
            reported.extend(batch);
        }
        assert_eq!(reported.last(), Some(&("a1".to_owned(), 3)));

        let saved = load(&db).await.unwrap();
        let read = saved["a1"].read(Offset::Start).unwrap();
        assert_eq!(events(&read), ["1", "2", "3"]);
        assert_eq!(read.next, 3);

        // A snapshot written later replaces them.
        write(&mut log, "snap", Some("9"));
        assert!(writer.flush(Duration::from_secs(5)).await);
        let saved = load(&db).await.unwrap();
        assert_eq!(
            events(&saved["a1"].read(Offset::Start).unwrap()),
            ["snap", "9"]
        );
        assert_eq!(saved["a1"].read(Offset::After(1)), Err(Gone));
    }
}
