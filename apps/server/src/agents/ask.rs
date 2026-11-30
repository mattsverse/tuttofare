//! Typed questions from the `ask_user` tool (`ask_user.ts`): a confirmation, a choice, a
//! multiple choice or free text.
//!
//! The extension opens an `editor` dialog titled [`ASK_TITLE`] whose `prefill` is an [`Ask`] as
//! JSON. The supervisor shows it as an [`InputRequest`], checks the person's answer against it, and
//! answers the dialog with the JSON result the agent gets ([`reply`]).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use super::supervisor::{AnswerError, InputAnswer, InputKind, InputRequest};

/// The dialog title that marks a typed question. `ask_user.ts` uses the same string.
pub(super) const ASK_TITLE: &str = "tuttofare:ask";

/// The kind of answer a typed `ask_user` question wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AskType {
    Text,
    Confirm,
    Choice,
    MultiChoice,
}

/// A typed question, as `ask_user.ts` sends it.
#[derive(Debug, Deserialize)]
struct Ask {
    #[serde(rename = "type")]
    kind: AskType,
    question: String,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    allow_other: bool,
    yes_label: Option<String>,
    no_label: Option<String>,
}

/// The question a pi `extension_ui_request` asks with [`ASK_TITLE`], if it is one.
pub(super) fn from_pi(event: &Value, id: String, expires_at: Option<i64>) -> Option<InputRequest> {
    if event["method"] != "editor" || event["title"] != ASK_TITLE {
        return None;
    }
    let ask: Ask = serde_json::from_str(event["prefill"].as_str()?).ok()?;
    let (kind, options) = match ask.kind {
        AskType::Text => (InputKind::Editor, Vec::new()),
        AskType::Confirm => (
            InputKind::Confirm,
            vec![
                ask.yes_label.unwrap_or_else(|| "Yes".into()),
                ask.no_label.unwrap_or_else(|| "No".into()),
            ],
        ),
        AskType::Choice => (InputKind::Select, ask.options),
        AskType::MultiChoice => (InputKind::MultiSelect, ask.options),
    };
    if matches!(ask.kind, AskType::Choice | AskType::MultiChoice) && options.is_empty() {
        return None;
    }
    Some(InputRequest {
        kind,
        title: ask.question,
        options,
        allow_other: ask.allow_other && ask.kind != AskType::Text,
        ask: Some(ask.kind),
        expires_at,
        ..InputRequest::new(id)
    })
}

/// The JSON the agent gets for `answer` (with `note`) to the typed question `request` of
/// `kind`, or why it does not fit the question.
pub(super) fn reply(
    request: &InputRequest,
    kind: AskType,
    answer: InputAnswer,
    note: Option<String>,
) -> Result<String, AnswerError> {
    let note = note.filter(|note| !note.trim().is_empty());
    if note.is_some() && !request.allow_other {
        return Err(AnswerError::Mismatch);
    }
    let mut out = Map::new();
    match (kind, answer) {
        (AskType::Choice, InputAnswer::Selected(picked))
            if picked.len() == 1 && picked.iter().all(|p| request.options.contains(p)) =>
        {
            out.insert("selected".into(), json!(picked));
        }
        // An answer in the person's own words is the whole answer: no note goes with it.
        (_, InputAnswer::Value(text))
            if !text.trim().is_empty()
                && note.is_none()
                && (kind == AskType::Text || request.allow_other) =>
        {
            out.insert("answer".into(), Value::String(text));
        }
        (AskType::Confirm, InputAnswer::Confirmed(yes)) => {
            out.insert("answer".into(), json!(if yes { "yes" } else { "no" }));
        }
        (AskType::MultiChoice, InputAnswer::Selected(picked))
            if !picked.is_empty() && picked.iter().all(|p| request.options.contains(p)) =>
        {
            // In the order the options are listed, each once.
            let selected: Vec<&String> = request
                .options
                .iter()
                .filter(|o| picked.contains(o))
                .collect();
            out.insert("selected".into(), json!(selected));
        }
        _ => return Err(AnswerError::Mismatch),
    }
    if let Some(note) = note {
        out.insert("note".into(), Value::String(note));
    }
    Ok(Value::Object(out).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(prefill: &Value) -> InputRequest {
        let event = json!({
            "type": "extension_ui_request",
            "id": "ui-1",
            "method": "editor",
            "title": ASK_TITLE,
            "prefill": prefill.to_string(),
        });
        from_pi(&event, "ui-1".into(), None).expect("a typed question")
    }

    fn answer(request: &InputRequest, answer: InputAnswer, note: Option<&str>) -> Option<Value> {
        let kind = request.ask?;
        reply(request, kind, answer, note.map(str::to_owned))
            .ok()
            .map(|reply| serde_json::from_str(&reply).unwrap())
    }

    #[test]
    fn the_extension_uses_the_same_title() {
        let extension = include_str!("ask_user.ts");
        assert!(extension.contains(&format!("const ASK_TITLE = '{ASK_TITLE}'")));
    }

    #[test]
    fn reads_only_its_own_dialogs() {
        let event = json!({"method": "editor", "title": "Notes", "prefill": "{}"});
        assert!(from_pi(&event, "ui-1".into(), None).is_none());
        let event = json!({"method": "editor", "title": ASK_TITLE, "prefill": "not json"});
        assert!(from_pi(&event, "ui-1".into(), None).is_none());
        let event = json!({"method": "editor", "title": ASK_TITLE,
            "prefill": json!({"type": "choice", "question": "Which?", "options": []}).to_string()});
        assert!(from_pi(&event, "ui-1".into(), None).is_none());
    }

    #[test]
    fn confirms_with_labels_and_a_note() {
        let request = ask(
            &json!({"type": "confirm", "question": "Ship it?", "allow_other": true,
            "yes_label": "Approve", "no_label": "Reject"}),
        );
        assert_eq!(request.kind, InputKind::Confirm);
        assert_eq!(request.title, "Ship it?");
        assert_eq!(request.options, ["Approve", "Reject"]);
        assert!(request.allow_other);

        assert_eq!(
            answer(&request, InputAnswer::Confirmed(true), None),
            Some(json!({"answer": "yes"}))
        );
        assert_eq!(
            answer(
                &request,
                InputAnswer::Confirmed(false),
                Some("not on Friday")
            ),
            Some(json!({"answer": "no", "note": "not on Friday"}))
        );
        assert_eq!(
            answer(&request, InputAnswer::Value("after the demo".into()), None),
            Some(json!({"answer": "after the demo"}))
        );

        let plain = ask(&json!({"type": "confirm", "question": "Ship it?"}));
        assert_eq!(plain.options, ["Yes", "No"]);
        assert!(!plain.allow_other);
        assert_eq!(
            answer(&plain, InputAnswer::Confirmed(true), Some("x")),
            None
        );
        assert_eq!(
            answer(&plain, InputAnswer::Value("maybe".into()), None),
            None
        );
    }

    #[test]
    fn picks_one_option() {
        let request = ask(&json!({"type": "choice", "question": "Which?", "options": ["A", "B"]}));
        assert_eq!(request.kind, InputKind::Select);
        let pick =
            |options: &[&str]| InputAnswer::Selected(options.iter().map(|&o| o.into()).collect());
        assert_eq!(
            answer(&request, pick(&["B"]), None),
            Some(json!({"selected": ["B"]}))
        );
        assert_eq!(answer(&request, pick(&["C"]), None), None);
        assert_eq!(answer(&request, pick(&["A", "B"]), None), None);
        assert_eq!(answer(&request, pick(&["A"]), Some("n")), None);
        assert_eq!(answer(&request, InputAnswer::Value("A".into()), None), None);

        let other = ask(
            &json!({"type": "choice", "question": "Which?", "options": ["A", "B"],
            "allow_other": true}),
        );
        assert_eq!(
            answer(&other, pick(&["A"]), Some("but quickly")),
            Some(json!({"selected": ["A"], "note": "but quickly"}))
        );
        assert_eq!(
            answer(&other, InputAnswer::Value("neither".into()), None),
            Some(json!({"answer": "neither"}))
        );
        // Typed words stay the person's own, even when they match an option.
        assert_eq!(
            answer(&other, InputAnswer::Value("A".into()), None),
            Some(json!({"answer": "A"}))
        );
        assert_eq!(answer(&other, InputAnswer::Value("  ".into()), None), None);
    }

    #[test]
    fn ticks_several_options() {
        let request = ask(&json!({"type": "multi_choice", "question": "Which?",
            "options": ["A", "B", "C"], "allow_other": true}));
        assert_eq!(request.kind, InputKind::MultiSelect);
        assert_eq!(
            answer(
                &request,
                InputAnswer::Selected(vec!["C".into(), "A".into(), "C".into()]),
                Some("thanks")
            ),
            Some(json!({"selected": ["A", "C"], "note": "thanks"}))
        );
        assert_eq!(
            answer(&request, InputAnswer::Selected(Vec::new()), None),
            None
        );
        assert_eq!(
            answer(&request, InputAnswer::Selected(vec!["D".into()]), None),
            None
        );
        assert_eq!(
            answer(&request, InputAnswer::Value("none of them".into()), None),
            Some(json!({"answer": "none of them"}))
        );
    }

    #[test]
    fn takes_free_text() {
        let request = ask(&json!({"type": "text", "question": "Why?", "allow_other": true}));
        assert_eq!(request.kind, InputKind::Editor);
        assert!(!request.allow_other);
        assert_eq!(
            answer(
                &request,
                InputAnswer::Value("line one\nline two".into()),
                None
            ),
            Some(json!({"answer": "line one\nline two"}))
        );
        assert_eq!(
            answer(&request, InputAnswer::Value(String::new()), None),
            None
        );
        assert_eq!(answer(&request, InputAnswer::Confirmed(true), None), None);
    }
}
