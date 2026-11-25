//! The one-line header on the message a trigger sends its agent, saying where it came from.
//!
//! pi stores only the text, so this module both writes the header and reads it back: the chat (see
//! [`crate::agents::agui`]) uses [`read`] to give clients the trigger as metadata instead of making
//! them parse text.

use serde::Serialize;

use super::TriggerKind;

/// What a trigger message's header says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Header {
    pub kind: TriggerKind,
    pub name: String,
    /// When the trigger fired, in epoch milliseconds. `None` when the time couldn't be written.
    pub at: Option<i64>,
}

/// The header line, ending in a newline, for `kind` trigger `name` fired at `at` (epoch ms).
#[must_use]
pub fn write(kind: TriggerKind, name: &str, at: i64) -> String {
    let when = jiff::Timestamp::from_millisecond(at).map_or_default(|at| at.to_string());
    format!("[{} trigger \"{name}\" at {when}]\n", kind.as_str())
}

/// The header at the start of `text`, when it has one.
#[must_use]
pub fn read(text: &str) -> Option<Header> {
    let (line, _) = text.split_once('\n')?;
    let line = line.strip_prefix('[')?.strip_suffix(']')?;
    let (kind, rest) = line.split_once(" trigger \"")?;
    // The name may hold quotes and even `" at `; the time never does.
    let (name, when) = rest.rsplit_once("\" at ")?;
    let kind = match kind {
        "schedule" => TriggerKind::Schedule,
        "webhook" => TriggerKind::Webhook,
        "watch" => TriggerKind::Watch,
        _ => return None,
    };
    Some(Header {
        kind,
        name: name.to_owned(),
        at: when
            .parse::<jiff::Timestamp>()
            .ok()
            .map(jiff::Timestamp::as_millisecond),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: i64 = 1_795_683_012_434;

    #[test]
    fn reads_back_what_it_writes() {
        for (kind, name) in [
            (TriggerKind::Watch, "Orbit task status changes"),
            (TriggerKind::Webhook, "The \"deploy\" hook"),
            (TriggerKind::Schedule, "Ping \" at noon"),
            (TriggerKind::Schedule, ""),
        ] {
            let text = format!(
                "{}Do the thing.\n{{\"ref\":\"main\"}}",
                write(kind, name, AT)
            );
            assert_eq!(
                read(&text),
                Some(Header {
                    kind,
                    name: name.to_owned(),
                    at: Some(AT)
                }),
                "{text}"
            );
        }
    }

    #[test]
    fn keeps_the_trigger_when_the_time_is_missing() {
        let header = read("[watch trigger \"Orbit\" at ]\nCheck.").unwrap();
        assert_eq!(header.at, None);
        assert_eq!(header.name, "Orbit");
    }

    #[test]
    fn leaves_other_messages_alone() {
        for text in [
            "Did the watch trigger \"Orbit\" at noon?\n",
            "[cron trigger \"x\" at 2026-11-26T08:00:00Z]\nNo.",
            "[watch trigger \"x\" at 2026-11-26T08:00:00Z]",
            "[sub-agent \"Scout\" (id) finished: Count]\nDone.",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
