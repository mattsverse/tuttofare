//! Teach (`src/computers/teach.rs`): a person records a task on the agent's screen, the agent gets
//! the log and frames, proposes a skill, and the person saves the draft. `tests/fixtures/fake-docker`
//! answers the recorder's actions and `tests/fixtures/fake-pi` logs the prompts it gets.
#![cfg(unix)]
#![allow(
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    reason = "integration tests: clippy.toml's in-test exemptions only reach `#[cfg(test)]` code"
)]

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::{TestApp, is_state, test_app};
use serde_json::{Value, json};
use tuttofare_server::agents::tools;

async fn give_computer(app: &TestApp, agent: &str, image: &str) {
    let (status, computer) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer"),
            Some(json!({"provider": "docker", "image": image})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{computer}");
}

/// The recorder actions the fake box ran, oldest first.
fn recorder_log(app: &TestApp) -> Vec<String> {
    std::fs::read_to_string(app.docker_state.join("drive"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|action| action["action"].as_str().map(str::to_owned))
        .filter(|action| action.starts_with("record_"))
        .collect()
}

/// The recording each recorder action named, oldest first.
fn recording_ids(app: &TestApp) -> Vec<String> {
    std::fs::read_to_string(app.docker_state.join("drive"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|action| {
            action["action"]
                .as_str()
                .is_some_and(|a| a.starts_with("record_"))
        })
        .map(|action| {
            action["params"]["id"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

/// The prompts the agent's fake pi got, oldest first.
fn prompts(app: &TestApp, agent: &str) -> Vec<Value> {
    let path = app
        .dir
        .path()
        .join("agents")
        .join(agent)
        .join("home")
        .join("prompts");
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn wait_until(what: &str, check: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "never {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A running agent with a desktop computer.
async fn teachable_agent(app: &TestApp) -> String {
    let agent = app.create_agent().await;
    give_computer(app, &agent, "tuttofare-desktop").await;
    app.wait_for(&agent, is_state("running")).await;
    agent
}

fn propose(name: &str) -> String {
    json!({"tool": "propose_skill", "params": {
        "name": name,
        "description": "File an invoice. Use when asked to file one.",
        "body": "1. Open Invoices.\n2. Click New.\n3. Type {{amount}}.",
    }})
    .to_string()
}

#[tokio::test]
async fn a_recording_reaches_the_agent() {
    let app = test_app().await;
    let agent = teachable_agent(&app).await;
    let teach = |path: &str| format!("/api/v1/agents/{agent}/computer/teach{path}");

    let (_, computer) = app
        .call("GET", &format!("/api/v1/agents/{agent}/computer"), None)
        .await;
    assert_eq!(computer["teach"]["available"], true, "{computer}");
    let extension = app
        .dir
        .path()
        .join("agents")
        .join(&agent)
        .join("home/.pi/agent/extensions/tuttofare-teach.ts");
    wait_until("given propose_skill", || extension.exists()).await;

    let (status, problem) = app
        .call("POST", &teach(""), Some(json!({"outcome": "  "})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    let (status, control) = app
        .call(
            "POST",
            &teach(""),
            Some(json!({"outcome": "File the invoice"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{control}");
    assert_eq!(control["teach"]["outcome"], "File the invoice");
    // Answered once the recorder records, not before.
    assert_eq!(control["teach"]["starting"], false);
    app.wait_for(&agent, |status| {
        status["control"]["teach"]["outcome"] == "File the invoice"
    })
    .await;
    let (status, problem) = app
        .call("POST", &teach(""), Some(json!({"outcome": "Again"})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "already_teaching");

    let (status, _) = app
        .call("POST", &teach("/pause"), Some(json!({"paused": true})))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    app.wait_for(&agent, |status| {
        status["control"]["teach"]["paused"] == true
    })
    .await;
    let (status, _) = app
        .call("POST", &teach("/pause"), Some(json!({"paused": false})))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app
        .call("POST", &teach("/type"), Some(json!({"text": "hunter2"})))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let session = control["teach"]["id"].as_str().unwrap();
    let (status, problem) = app
        .call("POST", &teach("/stop"), Some(json!({"session": session})))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{problem}");
    app.wait_for(&agent, |status| status["control"].is_null())
        .await;
    assert_eq!(
        recorder_log(&app),
        [
            "record_start",
            "record_pause",
            "record_pause",
            "record_protected",
            "record_stop"
        ]
    );
    let (status, problem) = app.call("POST", &teach("/stop"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "not_teaching");

    // The agent got the log and the frame in one message.
    let lesson = prompts(&app, &agent)
        .into_iter()
        .find(|prompt| prompt["images"].is_array())
        .expect("the recording reached the agent");
    let text = lesson["message"].as_str().unwrap();
    assert!(
        text.contains("What it achieves: File the invoice"),
        "{text}"
    );
    assert!(text.contains("on button \"New\""), "{text}");
    assert!(text.contains("propose_skill"), "{text}");
    assert!(
        !text.contains("hunter2"),
        "protected text never reaches the agent"
    );
    assert_eq!(
        lesson["images"],
        json!([{"type": "image", "data": "aGk=", "mimeType": "image/jpeg"}])
    );
}

#[tokio::test]
async fn a_proposed_skill_is_saved_by_the_person() {
    let app = test_app().await;
    let agent = teachable_agent(&app).await;

    // The agent proposes a skill: a draft, not a skill yet.
    let proposed = tools::run(&app.agents, &agent, &propose("file-invoice")).await;
    assert_eq!(proposed["ok"], true, "{proposed}");
    let status = app
        .wait_for(&agent, |status| {
            status["skill_drafts"]
                .as_array()
                .is_some_and(|d| d.len() == 1)
        })
        .await;
    let draft = &status["status"]["skill_drafts"][0];
    assert_eq!(draft["name"], "file-invoice");
    let (_, skills) = app.call("GET", &app.s("/skills"), None).await;
    assert_eq!(skills, json!([]));

    // The person saves it under a name of their own; it is turned on for the agent.
    let save = format!(
        "/api/v1/agents/{agent}/skill-drafts/{}/save",
        draft["id"].as_str().unwrap()
    );
    let edited = json!({
        "name": "file-an-invoice",
        "description": draft["description"],
        "body": draft["body"],
    });
    let (status, skill) = app.call("POST", &save, Some(edited.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{skill}");
    assert_eq!(skill["name"], "file-an-invoice");
    assert!(skill["created_by_user_id"].is_string());
    let (_, used) = app
        .call("GET", &format!("/api/v1/agents/{agent}/skills"), None)
        .await;
    assert_eq!(used["skill_ids"], json!([skill["id"]]));
    app.wait_for(&agent, |status| status["skill_drafts"] == json!([]))
        .await;
    let (status, _) = app.call("POST", &save, Some(edited)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a draft is saved once");
}

#[tokio::test]
async fn handing_back_while_recording_throws_the_recording_away() {
    let app = test_app().await;
    app.computers.spawn_teach_janitor();
    let agent = teachable_agent(&app).await;
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/teach"),
            Some(json!({"outcome": "File the invoice"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/control/release"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    wait_until("discarded", || {
        recorder_log(&app) == ["record_start", "record_discard"]
    })
    .await;
    // The discard names the recording it throws away, so it never reaches a newer one.
    let ids = recording_ids(&app);
    assert_ne!(ids[0], "");
    assert_eq!(ids[0], ids[1]);

    // Discarding on purpose sends nothing either.
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/teach"),
            Some(json!({"outcome": "File the invoice"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/teach/stop"),
            Some(json!({"discard": true})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(recorder_log(&app).last().unwrap(), "record_discard");
    app.wait_for(&agent, |status| status["control"].is_null())
        .await;
    assert!(
        prompts(&app, &agent)
            .iter()
            .all(|prompt| !prompt["images"].is_array())
    );
}

#[tokio::test]
async fn teach_needs_a_desktop_and_a_model_that_sees() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    give_computer(&app, &agent, "ubuntu:24.04").await;
    let start = format!("/api/v1/agents/{agent}/computer/teach");
    let (_, computer) = app
        .call("GET", &format!("/api/v1/agents/{agent}/computer"), None)
        .await;
    assert_eq!(computer["teach"]["available"], false);
    let (status, problem) = app
        .call("POST", &start, Some(json!({"outcome": "File the invoice"})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "teach_unavailable");
    app.call("DELETE", &format!("/api/v1/agents/{agent}/computer"), None)
        .await;

    give_computer(&app, &agent, "tuttofare-desktop").await;
    app.call(
        "PUT",
        &app.s("/secrets/OPENCODE_API_KEY"),
        Some(json!({"value": "sk-test"})),
    )
    .await;
    let (status, _) = app
        .call(
            "PATCH",
            &format!("/api/v1/agents/{agent}"),
            Some(json!({"model": "opencode-go/glm-5"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, computer) = app
        .call("GET", &format!("/api/v1/agents/{agent}/computer"), None)
        .await;
    assert_eq!(computer["teach"]["available"], false, "{computer}");
    assert!(
        computer["teach"]["reason"]
            .as_str()
            .unwrap()
            .contains("cannot see images")
    );
    let (status, problem) = app
        .call("POST", &start, Some(json!({"outcome": "File the invoice"})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "teach_unavailable");
    assert_eq!(recorder_log(&app), Vec::<String>::new());
}

#[tokio::test]
async fn a_draft_can_be_discarded() {
    let app = test_app().await;
    let agent = teachable_agent(&app).await;
    assert_eq!(
        tools::run(&app.agents, &agent, &propose("file-invoice")).await["ok"],
        true
    );
    // A second draft of the same name replaces the first.
    assert_eq!(
        tools::run(&app.agents, &agent, &propose("file-invoice")).await["ok"],
        true
    );
    let invalid = tools::run(&app.agents, &agent, &propose("Not A Name")).await;
    assert_eq!(invalid["ok"], false);
    let status = app
        .wait_for(&agent, |status| {
            status["skill_drafts"]
                .as_array()
                .is_some_and(|d| d.len() == 1)
        })
        .await;
    let discard = format!(
        "/api/v1/agents/{agent}/skill-drafts/{}",
        status["status"]["skill_drafts"][0]["id"].as_str().unwrap()
    );
    let (status, _) = app.call("DELETE", &discard, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    app.wait_for(&agent, |status| status["skill_drafts"] == json!([]))
        .await;
    let (status, _) = app.call("DELETE", &discard, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_draft_that_cannot_be_saved_stays() {
    let app = test_app().await;
    let agent = teachable_agent(&app).await;
    let (status, _) = app
        .call(
            "POST",
            &app.s("/skills"),
            Some(json!({"name": "file-invoice", "description": "Taken.", "body": "Taken."})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let proposed = tools::run(&app.agents, &agent, &propose("file-invoice")).await;
    assert!(
        proposed["result"]["note"]
            .as_str()
            .unwrap()
            .contains("rename"),
        "{proposed}"
    );
    let status = app
        .wait_for(&agent, |status| {
            status["skill_drafts"]
                .as_array()
                .is_some_and(|d| d.len() == 1)
        })
        .await;
    let draft = status["status"]["skill_drafts"][0].clone();
    let save = format!(
        "/api/v1/agents/{agent}/skill-drafts/{}/save",
        draft["id"].as_str().unwrap()
    );
    let (status, problem) = app
        .call(
            "POST",
            &save,
            Some(json!({"name": "file-invoice", "description": draft["description"], "body": draft["body"]})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    let (_, now) = app
        .call("GET", &format!("/api/v1/agents/{agent}"), None)
        .await;
    assert_eq!(
        now["status"]["skill_drafts"],
        json!([draft]),
        "it is still there"
    );
    let (status, _) = app
        .call(
            "POST",
            &save,
            Some(json!({"name": "file-an-invoice", "description": draft["description"], "body": draft["body"]})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn stale_requests_never_reach_a_newer_session() {
    let app = test_app().await;
    let agent = teachable_agent(&app).await;
    let teach = |path: &str| format!("/api/v1/agents/{agent}/computer/teach{path}");
    let (status, _) = app
        .call(
            "POST",
            &teach(""),
            Some(json!({"outcome": "File the invoice"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    // Requests a stale tab makes for another session change nothing.
    for (path, body) in [
        ("/pause", json!({"paused": true, "session": "another"})),
        ("/type", json!({"text": "hunter2", "session": "another"})),
        ("/stop", json!({"discard": true, "session": "another"})),
    ] {
        let (status, problem) = app.call("POST", &teach(path), Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}");
        assert_eq!(problem["code"], "not_teaching");
    }
    assert_eq!(recorder_log(&app), ["record_start"]);
    app.wait_for(&agent, |status| {
        status["control"]["teach"]["paused"] == false
    })
    .await;
}
