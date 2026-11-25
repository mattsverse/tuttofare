/// Milliseconds since the Unix epoch. Stored as `BIGINT` so SQLite and Postgres agree.
#[must_use]
pub fn now_millis() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}
