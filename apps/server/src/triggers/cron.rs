//! Standard 5-field cron (`minute hour day-of-month month day-of-week`) in an IANA time zone.
//!
//! `jiff-cron` wants a seconds field first and numbers days of the week Quartz-style (1 = Sunday),
//! unlike standard cron (1 = Monday). To keep `1-5` from silently meaning Sunday to Thursday,
//! days of the week must be names (`Mon-Fri`).

use std::str::FromStr;

use jiff_cron::Schedule;
use jiff_cron::jiff::Timestamp;
use jiff_cron::jiff::tz::TimeZone;

#[derive(Debug, Clone)]
pub struct Cron {
    schedule: Schedule,
    timezone: TimeZone,
}

impl Cron {
    /// Parses `expression` in `timezone`.
    ///
    /// # Errors
    ///
    /// A message for the user when either is invalid.
    #[expect(
        clippy::map_err_ignore,
        reason = "the user-facing messages replace the parser's"
    )]
    pub fn parse(expression: &str, timezone: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expression.split_whitespace().collect();
        let &[_, _, _, _, day_of_week] = fields.as_slice() else {
            return Err(
                "Use 5 fields: minute hour day-of-month month day-of-week, such as `0 9 * * Mon-Fri`."
                    .into(),
            );
        };
        if day_of_week.chars().any(|c| c.is_ascii_digit()) {
            return Err("Name the days of the week (Sun, Mon … Sat), such as `Mon-Fri`.".into());
        }
        let schedule = Schedule::from_str(&format!("0 {}", fields.join(" ")))
            .map_err(|_| format!("`{expression}` is not a valid cron expression."))?;
        let timezone = TimeZone::get(timezone)
            .map_err(|_| format!("`{timezone}` is not a known time zone, such as Europe/Rome."))?;
        Ok(Self { schedule, timezone })
    }

    /// The first run strictly after `after_ms` (epoch milliseconds).
    #[must_use]
    pub fn next_after(&self, after_ms: i64) -> Option<i64> {
        let after = Timestamp::from_millisecond(after_ms).ok()?;
        self.schedule
            .after(after.to_zoned(self.timezone.clone()))
            .next()
            .map(|next| next.timestamp().as_millisecond())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(text: &str) -> i64 {
        text.parse::<Timestamp>().unwrap().as_millisecond()
    }

    #[test]
    fn follows_the_time_zone() {
        let cron = Cron::parse("0 9 * * Mon-Fri", "Europe/Rome").unwrap();
        // Wednesday 2026-11-25, 08:30 in Rome.
        assert_eq!(
            cron.next_after(ms("2026-11-25T07:30:00Z")),
            Some(ms("2026-11-25T08:00:00Z"))
        );
        // Friday after nine: next is Monday.
        assert_eq!(
            cron.next_after(ms("2026-11-27T09:00:00Z")),
            Some(ms("2026-11-30T08:00:00Z"))
        );
    }

    #[test]
    fn is_strictly_after() {
        let cron = Cron::parse("*/15 * * * *", "UTC").unwrap();
        let at = ms("2026-11-25T09:15:00Z");
        assert_eq!(cron.next_after(at), Some(ms("2026-11-25T09:30:00Z")));
    }

    #[test]
    fn rejects_ambiguous_or_invalid_input() {
        assert!(Cron::parse("0 9 * * 1-5", "UTC").is_err());
        assert!(Cron::parse("0 0 9 * * Mon", "UTC").is_err());
        assert!(Cron::parse("61 * * * *", "UTC").is_err());
        assert!(Cron::parse("0 9 * * *", "Mars/Olympus").is_err());
    }
}
