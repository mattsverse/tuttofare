//! The agent's screen tools (`src/computers/screen.ts`, the `screen` call in `src/agents/tools.rs`)
//! on a Docker desktop, with `tests/fixtures/fake-docker` answering `tuttofare-drive`.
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

fn screen(action: &str, args: &Value) -> String {
    json!({"tool": "screen", "params": {"action": action, "args": args}}).to_string()
}

/// The actions the fake box ran, oldest first.
fn drive_log(app: &TestApp) -> Vec<Value> {
    std::fs::read_to_string(app.docker_state.join("drive"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn home_file(app: &TestApp, agent: &str, path: &str) -> std::path::PathBuf {
    app.dir
        .path()
        .join("agents")
        .join(agent)
        .join("home")
        .join(path)
}

/// Waits until the agent's fake pi started with a screen-images flag of `expected`.
async fn wait_for_flag(app: &TestApp, agent: &str, expected: &str) {
    let flag = home_file(app, agent, "screen-images");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if std::fs::read_to_string(&flag).is_ok_and(|text| text.trim() == expected) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the flag never became {expected}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn agents_with_a_screen_get_its_tools() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    app.wait_for(&agent, is_state("running")).await;
    let extension = home_file(&app, &agent, ".pi/agent/extensions/tuttofare-screen.ts");

    give_computer(&app, &agent, "ubuntu:24.04").await;
    app.wait_for(&agent, is_state("running")).await;
    assert!(!extension.exists(), "a plain image has no screen");
    app.call("DELETE", &format!("/api/v1/agents/{agent}/computer"), None)
        .await;

    give_computer(&app, &agent, "tuttofare-desktop").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !extension.exists() {
        assert!(tokio::time::Instant::now() < deadline, "no screen tools");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        std::fs::read_to_string(&extension)
            .unwrap()
            .contains("browser_navigate")
    );
    // Claude Sonnet sees images, so it gets the screenshot tools.
    wait_for_flag(&app, &agent, "1").await;

    // A text-only model does not.
    app.call(
        "PUT",
        &app.s("/secrets/OPENCODE_API_KEY"),
        Some(json!({"value": "sk-test"})),
    )
    .await;
    let (status, updated) = app
        .call(
            "PATCH",
            &format!("/api/v1/agents/{agent}"),
            Some(json!({"model": "opencode-go/glm-5"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    wait_for_flag(&app, &agent, "0").await;
    let refused = tools::run(
        &app.agents,
        &agent,
        &screen("desktop_screenshot", &json!({})),
    )
    .await;
    assert_eq!(refused["ok"], false);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("cannot see images"),
        "{refused}"
    );
    let snapshot = tools::run(&app.agents, &agent, &screen("browser_snapshot", &json!({}))).await;
    assert_eq!(snapshot["ok"], true, "{snapshot}");
}

#[tokio::test]
async fn agents_act_on_their_screen() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    give_computer(&app, &agent, "tuttofare-desktop").await;

    let opened = tools::run(
        &app.agents,
        &agent,
        &screen("browser_navigate", &json!({"url": "https://example.com"})),
    )
    .await;
    assert_eq!(
        opened,
        json!({"ok": true, "result": {"text": "Done.", "image": null}})
    );
    assert_eq!(
        drive_log(&app),
        [json!({"action": "browser_navigate", "params": {"url": "https://example.com"}})]
    );

    let shot = tools::run(
        &app.agents,
        &agent,
        &screen("desktop_screenshot", &json!({})),
    )
    .await;
    assert_eq!(shot["result"]["image"]["mime"], "image/jpeg", "{shot}");
    assert_eq!(shot["result"]["image"]["data"], "aGk=");

    // The box's refusals reach the agent as errors.
    let failed = tools::run(
        &app.agents,
        &agent,
        &screen("browser_click", &json!({"ref": "gone"})),
    )
    .await;
    assert_eq!(
        failed,
        json!({"ok": false, "error": "No element has the ref gone now."})
    );

    // Only the known actions reach the box.
    let unknown = tools::run(&app.agents, &agent, &screen("format_disk", &json!({}))).await;
    assert_eq!(unknown["ok"], false);
    assert_eq!(drive_log(&app).len(), 3);

    // A thinking level after the model keeps its screenshot tools.
    let (status, updated) = app
        .call(
            "PATCH",
            &format!("/api/v1/agents/{agent}"),
            Some(json!({"model": "anthropic/claude-sonnet-5-5:high"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    let shot = tools::run(
        &app.agents,
        &agent,
        &screen("desktop_screenshot", &json!({})),
    )
    .await;
    assert_eq!(shot["ok"], true, "{shot}");
}

#[tokio::test]
async fn the_agent_waits_while_a_person_has_control() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    give_computer(&app, &agent, "tuttofare-desktop").await;
    let control = format!("/api/v1/agents/{agent}/computer/control");
    let (status, _) = app.call("POST", &control, Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);

    let waiting = {
        let agents = app.agents.clone();
        let agent = agent.clone();
        let call = screen("browser_snapshot", &json!({}));
        tokio::spawn(async move { tools::run(&agents, &agent, &call).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished(), "waits while a person has control");
    assert!(drive_log(&app).is_empty(), "nothing reached the box");

    let (status, _) = app
        .call("POST", &format!("{control}/release"), Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let answer = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("still waiting after the handback")
        .unwrap();
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(drive_log(&app).len(), 1);
}

#[tokio::test]
async fn an_action_whose_run_ended_while_it_waited_is_dropped() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    give_computer(&app, &agent, "tuttofare-desktop").await;
    app.wait_for(&agent, is_state("running")).await;
    let control = format!("/api/v1/agents/{agent}/computer/control");
    app.call("POST", &control, Some(json!({}))).await;

    let run = app.agents.ended_runs(&agent);
    let waiting = {
        let agents = app.agents.clone();
        let agent = agent.clone();
        let call = screen("browser_click", &json!({"ref": "e1"}));
        tokio::spawn(async move { tools::run_call_in(&agents, &agent, "q1", &call, run).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The person stops the agent, then hands the screen back.
    app.call("POST", &format!("/api/v1/agents/{agent}/stop"), None)
        .await;
    app.wait_for(&agent, is_state("stopped")).await;
    app.call("POST", &format!("{control}/release"), Some(json!({})))
        .await;
    let answer = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("still waiting after the handback")
        .unwrap();
    assert_eq!(answer["ok"], false, "{answer}");
    assert!(
        drive_log(&app).is_empty(),
        "the stopped run's click never ran"
    );
}
