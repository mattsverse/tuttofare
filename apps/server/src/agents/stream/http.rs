//! The read side of the [Durable Streams protocol](https://github.com/durable-streams/durable-streams/blob/main/PROTOCOL.md)
//! over an agent's [`ChatStream`]: catch-up, long-poll and SSE reads of a JSON stream. The stream
//! is written by the server only, and never closed: a deleted agent's stream answers 404.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::{StreamExt, stream};
use serde::Serialize;
use tokio::time::Instant;

use super::{Gone, Offset, Read, json_array, offset};
use crate::agents::ChatStream;
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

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

/// Answers a read of `chat` from `from`.
///
/// # Errors
///
/// `410 Gone` when `from` is past the end of the stream.
pub async fn respond(
    chat: ChatStream,
    from: Offset,
    live: Option<Live>,
    cursor: Option<&str>,
) -> ApiResult<Response> {
    let read = chat.read(from).map_err(gone)?;
    match live {
        None => Ok(json(&read, None)),
        Some(Live::LongPoll) => {
            let cursor = next_cursor(cursor, now_millis() / 1000);
            // `now` waits at once, rather than answering with nothing.
            if !read.events.is_empty() && from != Offset::Now {
                return Ok(json(&read, Some(&cursor)));
            }
            let after = read.next;
            if !chat.wait_past(after, Instant::now() + LONG_POLL).await {
                let mut response = StatusCode::NO_CONTENT.into_response();
                stream_headers(response.headers_mut(), after, Some(&cursor));
                return Ok(response);
            }
            let read = chat.read(Offset::After(after)).map_err(gone)?;
            Ok(json(&read, Some(&cursor)))
        }
        Some(Live::Sse) => Ok(sse(chat, read, &next_cursor(cursor, now_millis() / 1000))),
    }
}

fn gone(_: Gone) -> ApiError {
    ApiError::Gone(
        "offset_gone",
        "This offset is past the end of the stream; read it from the start.".into(),
    )
}

fn json(read: &Read, cursor: Option<&str>) -> Response {
    let mut response = json_array(&read.events).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    stream_headers(headers, read.next, cursor);
    response
}

/// Every read returns all there is, so it is always up to date. The stream is private to people
/// of the agent's space, and what an offset reads changes as snapshots compact it: never cache.
fn stream_headers(headers: &mut HeaderMap, next: i64, cursor: Option<&str>) {
    if let Ok(next) = HeaderValue::from_str(&offset(next)) {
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

struct Following {
    chat: ChatStream,
    /// The first read, sent before waiting for more.
    first: Option<Read>,
    after: i64,
    cursor: Arc<str>,
    deadline: Instant,
}

fn sse(chat: ChatStream, first: Read, cursor: &str) -> Response {
    let following = Following {
        after: first.next,
        chat,
        first: Some(first),
        cursor: cursor.into(),
        deadline: Instant::now() + SSE_LIFETIME,
    };
    let events = stream::unfold(following, |mut following| async move {
        let read = if let Some(first) = following.first.take() {
            first
        } else {
            if !following
                .chat
                .wait_past(following.after, following.deadline)
                .await
            {
                return None;
            }
            following.chat.read(Offset::After(following.after)).ok()?
        };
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
            stream_next_offset: offset(read.next),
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
}
