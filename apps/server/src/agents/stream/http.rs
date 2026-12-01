//! The read side of the [Durable Streams protocol](https://github.com/durable-streams/durable-streams/blob/main/PROTOCOL.md):
//! catch-up, long-poll and SSE reads of a JSON stream, over any [`Source`] (an agent's
//! [`ChatStream`](crate::agents::ChatStream), the statuses of a space's agents). The streams are
//! written by the server only, and never closed.

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::{StreamExt, stream};
use serde::Serialize;
use tokio::time::Instant;

use super::{Gone, Offset, Read, json_array};
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

/// A stream that can be read from an offset and followed.
pub trait Source: Send + Sync + 'static {
    /// The items after `from`, up to the end of the stream.
    ///
    /// # Errors
    ///
    /// [`gone`] when the stream no longer has `from`; others when it cannot be read.
    fn read(&self, from: Offset) -> impl Future<Output = ApiResult<Read>> + Send;

    /// Waits until the stream may have items past position `after`, or until `deadline`. Whether
    /// it may.
    fn wait_past(&self, after: i64, deadline: Instant) -> impl Future<Output = bool> + Send;

    /// The offset given out for position `seq`. Offsets sort as text in the order of positions.
    fn offset(&self, seq: i64) -> String;
}

/// How a read follows the stream past what it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Live {
    LongPoll,
    Sse,
}

/// How long a long-poll waits for something new.
const LONG_POLL: Duration = Duration::from_secs(30);
/// How long an SSE response lasts; the reader then reconnects from its last offset, which lets
/// proxies and the server move connections along.
const SSE_LIFETIME: Duration = Duration::from_secs(60);

const NEXT_OFFSET: HeaderName = HeaderName::from_static("stream-next-offset");
const UP_TO_DATE: HeaderName = HeaderName::from_static("stream-up-to-date");
const CURSOR: HeaderName = HeaderName::from_static("stream-cursor");

/// Answers a read of `source` from `from`.
///
/// # Errors
///
/// What [`Source::read`] fails with.
pub async fn respond(
    source: impl Source,
    from: Offset,
    live: Option<Live>,
    cursor: Option<&str>,
) -> ApiResult<Response> {
    let read = source.read(from).await?;
    match live {
        None => Ok(json(&source, &read, None)),
        Some(Live::LongPoll) => {
            let cursor = next_cursor(cursor, now_millis() / 1000);
            // A read with nothing in it (always, from `now`) waits for more rather than answering
            // with nothing.
            if !read.events.is_empty() {
                return Ok(json(&source, &read, Some(&cursor)));
            }
            let deadline = Instant::now() + LONG_POLL;
            let mut after = read.next;
            // A source may wake for items its reader does not get (another space's agents), as
            // often as they come: the deadline holds however busy it is.
            while Instant::now() < deadline && source.wait_past(after, deadline).await {
                let read = source.read(Offset::After(after)).await?;
                if !read.events.is_empty() {
                    return Ok(json(&source, &read, Some(&cursor)));
                }
                after = read.next;
            }
            let mut response = StatusCode::NO_CONTENT.into_response();
            stream_headers(&source, response.headers_mut(), after, Some(&cursor));
            Ok(response)
        }
        Some(Live::Sse) => Ok(sse(source, read, &next_cursor(cursor, now_millis() / 1000))),
    }
}

/// The offset the read asked for is no longer there: the reader starts over from `-1`.
#[must_use]
pub fn gone(_: Gone) -> ApiError {
    ApiError::Gone(
        "offset_gone",
        "This offset is no longer in the stream; read it from the start.".into(),
    )
}

fn json(source: &impl Source, read: &Read, cursor: Option<&str>) -> Response {
    let mut response = json_array(&read.events).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    stream_headers(source, headers, read.next, cursor);
    response
}

/// Every read returns all there is, so it is always up to date. The streams are private to people
/// of a space, and what an offset reads changes as they compact: never cache.
fn stream_headers(source: &impl Source, headers: &mut HeaderMap, next: i64, cursor: Option<&str>) {
    if let Ok(next) = HeaderValue::from_str(&source.offset(next)) {
        headers.insert(NEXT_OFFSET, next);
    }
    headers.insert(UP_TO_DATE, HeaderValue::from_static("true"));
    if let Some(cursor) = cursor.and_then(|cursor| HeaderValue::from_str(cursor).ok()) {
        headers.insert(CURSOR, cursor);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Control<'a> {
    stream_next_offset: String,
    stream_cursor: &'a str,
    up_to_date: bool,
}

struct Following<S> {
    source: S,
    /// The first read, sent before waiting for more.
    first: Option<Read>,
    after: i64,
    cursor: Arc<str>,
    deadline: Instant,
}

impl<S: Source> Following<S> {
    /// The next read with something in it, or `None` once the response is over.
    async fn next(&mut self) -> Option<Read> {
        if let Some(first) = self.first.take() {
            return Some(first);
        }
        loop {
            if Instant::now() >= self.deadline
                || !self.source.wait_past(self.after, self.deadline).await
            {
                return None;
            }
            let read = self.source.read(Offset::After(self.after)).await.ok()?;
            if !read.events.is_empty() {
                return Some(read);
            }
            self.after = read.next;
        }
    }
}

fn sse(source: impl Source, first: Read, cursor: &str) -> Response {
    let following = Following {
        after: first.next,
        source,
        first: Some(first),
        cursor: cursor.into(),
        deadline: Instant::now() + SSE_LIFETIME,
    };
    let events = stream::unfold(following, |mut following| async move {
        let read = following.next().await?;
        following.after = read.next;
        let mut out = Vec::with_capacity(2);
        if !read.events.is_empty() {
            out.push(
                SseEvent::default()
                    .event("data")
                    .data(json_array(&read.events)),
            );
        }
        let control = Control {
            stream_next_offset: following.source.offset(read.next),
            stream_cursor: &following.cursor,
            up_to_date: true,
        };
        out.push(
            SseEvent::default()
                .event("control")
                .json_data(&control)
                .unwrap_or_else(|_| SseEvent::default().comment("unserializable control")),
        );
        Some((
            stream::iter(out.into_iter().map(Ok::<_, Infallible>)),
            following,
        ))
    })
    .flatten();
    let mut response = Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // Asks nginx not to buffer the stream.
    headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    response
}

/// 2024-10-09T00:00:00Z, where the protocol's cursor intervals start.
const CURSOR_EPOCH: i64 = 1_728_432_000;
const CURSOR_INTERVAL: i64 = 20;
/// At most this much jitter, in seconds, when a reader's cursor is not behind.
const CURSOR_JITTER: u32 = 3600;

/// The cursor for a live response at `now` (epoch seconds), given the reader's last one: the
/// current interval, or one past `previous` when that is not behind, so it never repeats.
fn next_cursor(previous: Option<&str>, now: i64) -> String {
    let interval = |at: i64| (at - CURSOR_EPOCH).div_euclid(CURSOR_INTERVAL);
    let current = interval(now);
    let next = match previous.and_then(|previous| previous.parse::<i64>().ok()) {
        Some(previous) if previous >= current => {
            let jitter = 1 + getrandom::u32().unwrap_or_default() % CURSOR_JITTER;
            // A cursor no server gave out (it overflows) starts over from the clock.
            previous
                .checked_add(1)
                .map_or(current, |next| next.max(interval(now + i64::from(jitter))))
        }
        _ => current,
    };
    next.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_follow_the_clock_and_never_repeat() {
        let now = CURSOR_EPOCH + 20 * 100 + 5;
        assert_eq!(next_cursor(None, now), "100");
        assert_eq!(next_cursor(Some("99"), now), "100");
        assert_eq!(next_cursor(Some("junk"), now), "100");
        for previous in ["100", "150"] {
            let next: i64 = next_cursor(Some(previous), now).parse().unwrap();
            let previous: i64 = previous.parse().unwrap();
            assert!(next > previous, "{next} after {previous}");
            assert!(next <= previous.max(100) + 181, "{next} jumps too far");
        }
        assert_eq!(next_cursor(Some(&i64::MAX.to_string()), now), "100");
    }

    /// An item of [`Fake`] at its position.
    type Item = (i64, Arc<str>);

    /// A stream whose position moves for items only some are for: `visible` holds this reader's.
    #[derive(Clone, Default)]
    struct Fake {
        head: Arc<tokio::sync::watch::Sender<i64>>,
        visible: Arc<std::sync::Mutex<Vec<Item>>>,
    }

    impl Fake {
        fn push(&self, item: Option<&str>) {
            let seq = *self.head.borrow() + 1;
            if let Some(item) = item {
                self.visible.lock().unwrap().push((seq, item.into()));
            }
            self.head.send_replace(seq);
        }
    }

    impl Source for Fake {
        fn read(&self, from: Offset) -> impl Future<Output = ApiResult<Read>> + Send {
            let next = *self.head.borrow();
            let after = match from {
                Offset::Start => -1,
                Offset::Now => next,
                Offset::After(after) => after,
            };
            let events = self
                .visible
                .lock()
                .unwrap()
                .iter()
                .filter(|(seq, _)| *seq > after)
                .map(|(_, item)| Arc::clone(item))
                .collect();
            std::future::ready(Ok(Read { events, next }))
        }

        async fn wait_past(&self, after: i64, deadline: Instant) -> bool {
            let mut head = self.head.subscribe();
            matches!(
                tokio::time::timeout_at(deadline, head.wait_for(|head| *head > after)).await,
                Ok(Ok(_))
            )
        }

        fn offset(&self, seq: i64) -> String {
            seq.to_string()
        }
    }

    async fn body(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_poll_waits_past_changes_that_are_not_for_its_reader() {
        let fake = Fake::default();
        let poll = tokio::spawn(respond(
            fake.clone(),
            Offset::Now,
            Some(Live::LongPoll),
            None,
        ));
        tokio::time::sleep(Duration::from_secs(1)).await;
        fake.push(None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!poll.is_finished(), "nothing for this reader yet");
        fake.push(Some("1"));
        let response = poll.await.unwrap().unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[NEXT_OFFSET], "2");
        assert_eq!(body(response).await, "[1]");

        // Only changes for others until it gives up: nothing came.
        let poll = tokio::spawn(respond(
            fake.clone(),
            Offset::After(2),
            Some(Live::LongPoll),
            None,
        ));
        tokio::time::sleep(Duration::from_secs(1)).await;
        fake.push(None);
        let response = poll.await.unwrap().unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(response.headers()[NEXT_OFFSET], "3");
    }

    #[tokio::test(start_paused = true)]
    async fn an_sse_response_ends_and_sends_only_what_is_for_its_reader() {
        let fake = Fake::default();
        fake.push(Some("1"));
        let response = respond(fake.clone(), Offset::Start, Some(Live::Sse), None)
            .await
            .unwrap();
        let pushing = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            fake.push(None);
            tokio::time::sleep(Duration::from_secs(1)).await;
            fake.push(Some("3"));
        });
        // It ends on its own, so a server shutting down does not wait on it for ever.
        let text = tokio::time::timeout(SSE_LIFETIME * 2, body(response))
            .await
            .expect("the response ended");
        pushing.await.unwrap();
        let data: Vec<&str> = text
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .collect();
        // One cursor for the whole response, whatever the clock said.
        let cursor = data
            .get(1)
            .and_then(|control| serde_json::from_str::<serde_json::Value>(control).ok())
            .and_then(|control| control["streamCursor"].as_str().map(str::to_owned))
            .expect("a control event");
        let control = |next: &str| {
            format!(r#"{{"streamNextOffset":"{next}","streamCursor":"{cursor}","upToDate":true}}"#)
        };
        assert_eq!(data, ["[1]", &control("1"), "[3]", &control("3")]);
    }

    /// A stream that changes every second, never for its reader, and whose waits do not watch
    /// the deadline.
    struct Busy;

    impl Source for Busy {
        fn read(&self, _: Offset) -> impl Future<Output = ApiResult<Read>> + Send {
            let next = now_millis();
            std::future::ready(Ok(Read {
                events: Vec::new(),
                next,
            }))
        }

        async fn wait_past(&self, _: i64, _: Instant) -> bool {
            tokio::time::sleep(Duration::from_secs(1)).await;
            true
        }

        fn offset(&self, seq: i64) -> String {
            seq.to_string()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn live_reads_end_on_time_however_busy_the_stream() {
        let poll = respond(Busy, Offset::Now, Some(Live::LongPoll), None);
        let response = tokio::time::timeout(LONG_POLL * 2, poll)
            .await
            .expect("the long-poll ended")
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let response = respond(Busy, Offset::Now, Some(Live::Sse), None)
            .await
            .unwrap();
        tokio::time::timeout(SSE_LIFETIME * 2, body(response))
            .await
            .expect("the SSE response ended");
    }

    /// A stream with an item that came in while a read from `now` was being made.
    struct Racy;

    impl Source for Racy {
        fn read(&self, _: Offset) -> impl Future<Output = ApiResult<Read>> + Send {
            std::future::ready(Ok(Read {
                events: vec!["1".into()],
                next: 1,
            }))
        }

        async fn wait_past(&self, _: i64, deadline: Instant) -> bool {
            tokio::time::sleep_until(deadline).await;
            false
        }

        fn offset(&self, seq: i64) -> String {
            seq.to_string()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_poll_from_now_sends_what_its_read_found() {
        let response = respond(Racy, Offset::Now, Some(Live::LongPoll), None)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body(response).await, "[1]");
    }
}
