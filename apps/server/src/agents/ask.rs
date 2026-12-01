//! Typed questions from the `ask_user` tool (`ask_user.ts`): a confirmation, a choice, a
//! multiple choice or free text, alone or several in one form.
//!
//! The extension opens an `editor` dialog titled [`ASK_TITLE`] whose `prefill` is an [`Ask`], or
//! `{"questions": [Ask, …]}` for a form, as JSON. The supervisor shows it as an [`InputRequest`],
//! checks the person's answer against it, and answers the dialog with the JSON result the agent
//! gets ([`reply`], [`form_reply`]).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use super::supervisor::{AnswerError, InputAnswer, InputKind, InputRequest};

/// The dialog title that marks a typed question. `ask_user.ts` uses the same string.
pub(super) const ASK_TITLE: &str = "tuttofare:ask";

/// The most questions one form asks. `ask_user.ts` refuses more.
pub(super) const MAX_QUESTIONS: usize = 10;

/// The kind of answer a typed `ask_user` question wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AskType {
    Text,
    Confirm,
    Choice,
    MultiChoice,
}

/// One question of a form (`InputKind::Form`). It is answered like a typed question on its own:
/// picks as `selected` (one for `choice`), yes or no as `confirmed`, words as `value`, and with
/// `allow_other` a `note` with a pick, or a `value` instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FormQuestion {
    pub ask: AskType,
    pub title: String,
    /// The options for `choice` and `multi_choice`; the labels of the yes and no buttons for
    /// `confirm`.
    pub options: Vec<String>,
    pub allow_other: bool,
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

/// What a typed dialog's `prefill` holds: a form of several questions, or one.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Prefill {
    Form { questions: Vec<Ask> },
    One(Ask),
}

impl Ask {
    /// The question as shown, or `None` when it cannot be answered (a choice without options).
    fn read(self) -> Option<FormQuestion> {
        let options = match self.kind {
            AskType::Text => Vec::new(),
            AskType::Confirm => vec![
                self.yes_label.unwrap_or_else(|| "Yes".into()),
                self.no_label.unwrap_or_else(|| "No".into()),
            ],
            AskType::Choice | AskType::MultiChoice if self.options.is_empty() => return None,
            AskType::Choice | AskType::MultiChoice => self.options,
        };
        Some(FormQuestion {
            ask: self.kind,
            title: self.question,
            options,
            allow_other: self.allow_other && self.kind != AskType::Text,
        })
    }
}

/// The question a pi `extension_ui_request` asks with [`ASK_TITLE`], if it is one.
pub(super) fn from_pi(event: &Value, id: String, expires_at: Option<i64>) -> Option<InputRequest> {
    if event["method"] != "editor" || event["title"] != ASK_TITLE {
        return None;
    }
    let request = InputRequest {
        expires_at,
        ..InputRequest::new(id)
    };
    match serde_json::from_str(event["prefill"].as_str()?).ok()? {
        Prefill::One(ask) => {
            let question = ask.read()?;
            Some(InputRequest {
                kind: match question.ask {
                    AskType::Text => InputKind::Editor,
                    AskType::Confirm => InputKind::Confirm,
                    AskType::Choice => InputKind::Select,
                    AskType::MultiChoice => InputKind::MultiSelect,
                },
                title: question.title,
                options: question.options,
                allow_other: question.allow_other,
                ask: Some(question.ask),
                ..request
            })
        }
        Prefill::Form { questions } => {
            if questions.is_empty() || questions.len() > MAX_QUESTIONS {
                return None;
            }
            let questions: Vec<FormQuestion> = questions
                .into_iter()
                .map(Ask::read)
                .collect::<Option<_>>()?;
            Some(InputRequest {
                kind: InputKind::Form,
                // One question reads as itself; several as a form that shows each in turn.
                title: match questions.as_slice() {
                    [question] => question.title.clone(),
                    _ => format!("{} questions", questions.len()),
                },
                questions,
                ..request
            })
        }
    }
}

/// The JSON the agent gets for `answer` (with `note`) to the typed question `request` of
/// `kind`, or why it does not fit the question.
pub(super) fn reply(
    request: &InputRequest,
    kind: AskType,
    answer: InputAnswer,
    note: Option<String>,
) -> Result<String, AnswerError> {
    let question = FormQuestion {
        ask: kind,
        title: String::new(),
        options: request.options.clone(),
        allow_other: request.allow_other,
    };
    Ok(answer_to(&question, answer, note)?.to_string())
}

/// The JSON the agent gets for `answers` to a form's `questions`: `{"answers": […]}`, each as
/// [`reply`] gives it, in order. Every question needs its answer.
pub(super) fn form_reply(
    questions: &[FormQuestion],
    answers: Vec<(InputAnswer, Option<String>)>,
) -> Result<String, AnswerError> {
    if answers.len() != questions.len() {
        return Err(AnswerError::Mismatch);
    }
    let answers = questions
        .iter()
        .zip(answers)
        .map(|(question, (answer, note))| answer_to(question, answer, note))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "answers": answers }).to_string())
}

/// The agent's JSON for `answer` (with `note`) to `question`, or why it does not fit.
fn answer_to(
    question: &FormQuestion,
    answer: InputAnswer,
    note: Option<String>,
) -> Result<Value, AnswerError> {
    let kind = question.ask;
    let note = note.filter(|note| !note.trim().is_empty());
    if note.is_some() && !question.allow_other {
        return Err(AnswerError::Mismatch);
    }
    let mut out = Map::new();
    match (kind, answer) {
        (AskType::Choice, InputAnswer::Selected(picked))
            if picked.len() == 1 && picked.iter().all(|p| question.options.contains(p)) =>
        {
            out.insert("selected".into(), json!(picked));
        }
        // An answer in the person's own words is the whole answer: no note goes with it.
        (_, InputAnswer::Value(text))
            if !text.trim().is_empty()
                && note.is_none()
                && (kind == AskType::Text || question.allow_other) =>
        {
            out.insert("answer".into(), Value::String(text));
        }
        (AskType::Confirm, InputAnswer::Confirmed(yes)) => {
            out.insert("answer".into(), json!(if yes { "yes" } else { "no" }));
        }
        (AskType::MultiChoice, InputAnswer::Selected(picked))
            if !picked.is_empty() && picked.iter().all(|p| question.options.contains(p)) =>
        {
            // In the order the options are listed, each once.
            let selected: Vec<&String> = question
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
    Ok(Value::Object(out))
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

    #[test]
    fn reads_a_form_of_mixed_questions() {
        let request = ask(&json!({"questions": [
            {"type": "confirm", "question": "Ship it?", "yes_label": "Approve"},
            {"type": "choice", "question": "Where?", "options": ["eu", "us"], "allow_other": true},
            {"type": "multi_choice", "question": "Who?", "options": ["Ann", "Bo"]},
            {"type": "text", "question": "Why?", "allow_other": true},
        ]}));
        assert_eq!(request.kind, InputKind::Form);
        assert_eq!(request.ask, None);
        assert_eq!(request.title, "4 questions");
        let kinds: Vec<AskType> = request.questions.iter().map(|q| q.ask).collect();
        assert_eq!(
            kinds,
            [
                AskType::Confirm,
                AskType::Choice,
                AskType::MultiChoice,
                AskType::Text
            ]
        );
        assert_eq!(request.questions[0].options, ["Approve", "No"]);
        assert!(request.questions[1].allow_other);
        assert!(!request.questions[3].allow_other);

        let reply = form_reply(
            &request.questions,
            vec![
                (InputAnswer::Confirmed(false), None),
                (InputAnswer::Value("asia".into()), None),
                (InputAnswer::Selected(vec!["Bo".into(), "Ann".into()]), None),
                (InputAnswer::Value("because".into()), None),
            ],
        )
        .expect("answers that fit");
        assert_eq!(
            serde_json::from_str::<Value>(&reply).unwrap(),
            json!({"answers": [
                {"answer": "no"},
                {"answer": "asia"},
                {"selected": ["Ann", "Bo"]},
                {"answer": "because"},
            ]})
        );
        let pick = |options: &[&str], note: Option<&str>| {
            (
                InputAnswer::Selected(options.iter().map(|&o| o.into()).collect()),
                note.map(str::to_owned),
            )
        };
        let choice = &request.questions[1..2];
        assert_eq!(
            form_reply(choice, vec![pick(&["eu"], Some("soon"))]).ok(),
            Some(json!({"answers": [{"selected": ["eu"], "note": "soon"}]}).to_string())
        );
        // Every question needs an answer that fits it.
        assert!(form_reply(choice, Vec::new()).is_err());
        assert!(form_reply(choice, vec![pick(&["eu"], None), pick(&["us"], None)]).is_err());
        assert!(form_reply(choice, vec![pick(&["mars"], None)]).is_err());
        assert!(form_reply(&request.questions[2..3], vec![pick(&["Ann"], Some("n"))]).is_err());
    }

    #[test]
    fn refuses_forms_it_cannot_show() {
        let form = |questions: Value| {
            let event = json!({"method": "editor", "title": ASK_TITLE,
                "prefill": json!({"questions": questions}).to_string()});
            from_pi(&event, "ui-1".into(), None)
        };
        let text = json!({"type": "text", "question": "Why?"});
        assert!(form(json!([])).is_none());
        assert!(form(json!(vec![text.clone(); MAX_QUESTIONS + 1])).is_none());
        assert!(form(json!([text, {"type": "choice", "question": "Which?"}])).is_none());
        let one = form(json!([{"type": "text", "question": "Why?"}])).expect("one question");
        assert_eq!(one.kind, InputKind::Form);
        assert_eq!(one.questions.len(), 1);
        assert_eq!(one.title, "Why?");
        assert!(
            form(json!(vec![
                json!({"type": "text", "question": "Why?"});
                MAX_QUESTIONS
            ]))
            .is_some()
        );
    }
}
