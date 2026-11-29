//! Control of a computer's screen (`src/computers/control.rs`): taking and handing back control,
//! the agent's `request_takeover`, and the screen dropping input from people without control.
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
use common::{TestApp, is_state, open_screen, open_screen_as, serve, test_app};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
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

/// The agent calls `request_takeover` as pi's dialog `request_id`; the handle gives the answer.
fn request_takeover(app: &TestApp, agent: &str, request_id: &str) -> JoinHandle<Value> {
    let (agents, agent, request_id) = (app.agents.clone(), agent.to_owned(), request_id.to_owned());
    let payload = json!({"tool": "request_takeover", "params": {"reason": "Sign in to the bank."}});
    tokio::spawn(async move {
        tools::run_call(&agents, &agent, &request_id, &payload.to_string()).await
    })
}

async fn answer(handle: JoinHandle<Value>) -> Value {
    let answer = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("the tool never answered")
        .unwrap();
    assert_eq!(answer["ok"], true, "{answer}");
    answer["result"].clone()
}

fn waits_for(request_id: &str) -> impl Fn(&Value) -> bool + '_ {
    move |status| {
        status["pending_input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|request| request["id"] == request_id && request["kind"] == "takeover")
    }
}

async fn member_cookie(app: &TestApp) -> String {
    let (status, invite) = app
        .call("POST", &app.s("/invites"), Some(json!({"role": "member"})))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{invite}");
    app.sign_up(invite["url"].as_str().unwrap(), "b@example.com")
        .await
}

#[tokio::test]
async fn people_take_over_when_the_agent_asks() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    give_computer(&app, &agent, "tuttofare-desktop").await;
    app.wait_for(&agent, is_state("running")).await;
    let control = format!("/api/v1/agents/{agent}/computer/control");
    let release = format!("{control}/release");

    let waiting = request_takeover(&app, &agent, "q1");
    let status = app.wait_for(&agent, waits_for("q1")).await["status"].clone();
    assert_eq!(status["pending_input"][0]["title"], "Sign in to the bank.");
    assert!(status["pending_input"][0]["expires_at"].is_i64());

    let member = member_cookie(&app).await;
    let (status, problem) = app
        .call_as(&member, "POST", &release, Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "not_in_control");

    let (status, taken) = app.call("POST", &control, Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{taken}");
    assert_eq!(taken["user_name"], "A");
    app.wait_for(&agent, |status| status["control"]["user_name"] == "A")
        .await;
    // Renewing keeps it; nobody else gets it meanwhile.
    let (status, _) = app
        .call("POST", &control, Some(json!({"active": false})))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, problem) = app
        .call_as(&member, "POST", &control, Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "control_taken");
    // Only the holder can say they are done. The member's client resumed as run-b, so it is
    // shown the question again rather than a finished run.
    let mut stream = app.agui_stream(&agent).await;
    let (status, problem) = app
        .call_as(
            &member,
            "POST",
            &format!("/api/v1/agents/{agent}/input/q1"),
            Some(json!({"value": "Done", "run_id": "run-b"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "control_taken");
    let events = stream
        .until(|event| event["type"] == "RUN_FINISHED" && event["runId"] == "run-b")
        .await;
    let finished = events.last().unwrap();
    assert_eq!(finished["outcome"]["type"], "interrupt", "{finished}");
    assert_eq!(finished["outcome"]["interrupts"][0]["id"], "q1");
    assert!(!waiting.is_finished(), "waits while a person has control");

    let (status, _) = app
        .call("POST", &release, Some(json!({"note": "  Signed in.  "})))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let result = answer(waiting).await;
    assert_eq!(result["outcome"], "handed_back");
    let message = result["message"].as_str().unwrap();
    assert!(
        message.starts_with("A handed the computer back."),
        "{message}"
    );
    assert!(message.contains("\n\nSigned in.\n\n"), "{message}");
    app.wait_for(&agent, |status| {
        status["control"].is_null() && status["pending_input"] == json!([])
    })
    .await;
    // A renewal that arrives after the handback does not take control again.
    let (status, problem) = app
        .call("POST", &control, Some(json!({"renew": true})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "control_lapsed");
    let (_, agent_now) = app
        .call("GET", &format!("/api/v1/agents/{agent}"), None)
        .await;
    assert!(agent_now["status"]["control"].is_null());

    // Now the member may take control.
    let (status, _) = app
        .call_as(&member, "POST", &control, Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn people_answer_takeovers_in_the_conversation() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    give_computer(&app, &agent, "tuttofare-desktop").await;

    // Dismissing declines.
    let waiting = request_takeover(&app, &agent, "q1");
    app.wait_for(&agent, waits_for("q1")).await;
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/input/q1"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let result = answer(waiting).await;
    assert_eq!(result["outcome"], "declined");
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .starts_with("A declined")
    );

    // Answering with a note hands control back.
    let waiting = request_takeover(&app, &agent, "q2");
    app.wait_for(&agent, waits_for("q2")).await;
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/control"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/input/q2"),
            Some(json!({"value": "Done"})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let result = answer(waiting).await;
    assert_eq!(result["outcome"], "handed_back");
    assert!(result["message"].as_str().unwrap().contains("Done"));
    app.wait_for(&agent, |status| status["control"].is_null())
        .await;

    // A takeover is not a confirmation.
    let waiting = request_takeover(&app, &agent, "q3");
    app.wait_for(&agent, waits_for("q3")).await;
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/input/q3"),
            Some(json!({"confirmed": true})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Deleting the computer ends the request.
    app.call("DELETE", &format!("/api/v1/agents/{agent}/computer"), None)
        .await;
    assert_eq!(answer(waiting).await["outcome"], "lapsed");
}

#[tokio::test]
async fn stopping_the_agent_withdraws_its_requests() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    give_computer(&app, &agent, "tuttofare-desktop").await;
    app.wait_for(&agent, is_state("running")).await;
    let waiting = request_takeover(&app, &agent, "q1");
    app.wait_for(&agent, waits_for("q1")).await;
    let (status, _) = app
        .call("POST", &format!("/api/v1/agents/{agent}/stop"), None)
        .await;
    assert!(status.is_success(), "{status}");
    assert_eq!(answer(waiting).await["outcome"], "cancelled");
}

#[tokio::test]
async fn requests_from_a_run_that_ended_are_withdrawn() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    give_computer(&app, &agent, "tuttofare-desktop").await;
    app.wait_for(&agent, is_state("running")).await;
    // pi asked during this run, but the run ended before Tuttofare registered the request.
    let run = app.agents.ended_runs(&agent);
    app.call("POST", &format!("/api/v1/agents/{agent}/stop"), None)
        .await;
    app.wait_for(&agent, is_state("stopped")).await;
    let payload = json!({"tool": "request_takeover", "params": {"reason": "Sign in."}});
    let answer = tokio::time::timeout(
        Duration::from_secs(10),
        tools::run_call_in(&app.agents, &agent, "q1", &payload.to_string(), run),
    )
    .await
    .expect("the request kept waiting");
    assert_eq!(answer["result"]["outcome"], "cancelled", "{answer}");
    let (_, agent_now) = app
        .call("GET", &format!("/api/v1/agents/{agent}"), None)
        .await;
    assert_eq!(agent_now["status"]["pending_input"], json!([]));
}

#[tokio::test]
async fn only_agents_with_a_screen_ask() {
    let app = test_app().await;
    let agent = app.create_agent().await;
    app.wait_for(&agent, is_state("running")).await;
    let extension = app
        .dir
        .path()
        .join("agents")
        .join(&agent)
        .join("home/.pi/agent/extensions/tuttofare-takeover.ts");

    give_computer(&app, &agent, "ubuntu:24.04").await;
    app.wait_for(&agent, is_state("running")).await;
    assert!(!extension.exists(), "a plain image has no screen");
    let payload = json!({"tool": "request_takeover", "params": {"reason": "Sign in."}});
    let refused = tools::run(&app.agents, &agent, &payload.to_string()).await;
    assert_eq!(refused["ok"], false);
    assert_eq!(
        refused["error"],
        "Your computer has no screen a person could take over."
    );
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/control"),
            Some(json!({})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "control itself needs no screen check"
    );
    app.call("DELETE", &format!("/api/v1/agents/{agent}/computer"), None)
        .await;

    give_computer(&app, &agent, "tuttofare-desktop").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !extension.exists() {
        assert!(tokio::time::Instant::now() < deadline, "no takeover tool");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let source = std::fs::read_to_string(&extension).unwrap();
    assert!(source.contains("request_takeover"));
}

/// Reads from the screen until `expected` bytes came back.
async fn read_echo<S>(screen: &mut S, expected: usize) -> Vec<u8>
where
    S: futures_util::Stream<
            Item = Result<
                tokio_tungstenite::tungstenite::Message,
                tokio_tungstenite::tungstenite::Error,
            >,
        > + Unpin,
{
    use futures_util::StreamExt;
    let mut echoed = Vec::new();
    while echoed.len() < expected {
        let message = tokio::time::timeout(Duration::from_secs(10), screen.next())
            .await
            .expect("the screen sent nothing")
            .unwrap()
            .unwrap();
        echoed.extend_from_slice(&message.into_data());
    }
    echoed
}

#[tokio::test]
async fn the_screen_drops_input_from_people_without_control() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;

    let app = test_app().await;
    let address = serve(&app).await;
    let origin = "http://127.0.0.1:8888";
    let agent = app.create_agent().await;
    give_computer(&app, &agent, "tuttofare-desktop").await;
    let member = member_cookie(&app).await;

    let key = [4, 1, 0, 0, 0, 0, 0, 0x61];
    let update = [3, 1, 0, 0, 0, 0, 5, 0, 3, 32];
    let handshake = b"RFB 003.008\n\x01\x01";
    let mut viewer = open_screen_as(&member, address, &agent, origin)
        .await
        .unwrap();
    let mut screen = open_screen(&app, address, &agent, origin).await.unwrap();
    for socket in [&mut viewer, &mut screen] {
        socket
            .send(Message::Binary(handshake.to_vec().into()))
            .await
            .unwrap();
        assert_eq!(read_echo(socket, handshake.len()).await, handshake);
    }

    // Without control, only the update request gets through (the fake VNC server echoes).
    let mut both = key.to_vec();
    both.extend_from_slice(&update);
    screen
        .send(Message::Binary(both.clone().into()))
        .await
        .unwrap();
    assert_eq!(read_echo(&mut screen, update.len()).await, update);

    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/control"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    screen
        .send(Message::Binary(both.clone().into()))
        .await
        .unwrap();
    assert_eq!(read_echo(&mut screen, both.len()).await, both);
    // Someone watching still cannot type.
    viewer.send(Message::Binary(both.into())).await.unwrap();
    assert_eq!(read_echo(&mut viewer, update.len()).await, update);

    // Keys held down when control ends are let go: the holder's own key-ups no longer get through.
    let shift_down = [4, 1, 0, 0, 0, 0, 0xff, 0xe1];
    screen
        .send(Message::Binary(shift_down.to_vec().into()))
        .await
        .unwrap();
    assert_eq!(read_echo(&mut screen, 8).await, shift_down);
    let (status, _) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/control/release"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The "a" pressed earlier was never let go either.
    assert_eq!(
        read_echo(&mut screen, 16).await,
        [4, 0, 0, 0, 0, 0, 0, 0x61, 4, 0, 0, 0, 0, 0, 0xff, 0xe1]
    );

    // Something the screen cannot read closes it.
    screen.send(Message::Binary(vec![99].into())).await.unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(10), async {
        use futures_util::StreamExt;
        loop {
            match screen.next().await {
                None | Some(Err(_) | Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the screen stayed open");
}
