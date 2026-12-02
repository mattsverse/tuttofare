//! Agents managing themselves through the tools in `src/agents/tools.rs`: profile, schedules,
//! watches and webhooks. Trigger changes wait for an owner's approval (`src/approvals.rs`).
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

async fn tool(app: &TestApp, agent: &str, call: Value) -> Value {
    tools::run(&app.agents, agent, &call.to_string()).await
}

/// The answers the agent's fake pi received for its tool calls, oldest first.
async fn wait_for_answers(app: &TestApp, agent: &str, count: usize) -> Vec<Value> {
    let path = app
        .dir
        .path()
        .join("agents")
        .join(agent)
        .join("home/answers");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let answers: Vec<Value> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        if answers.len() >= count {
            return answers;
        }
        assert!(tokio::time::Instant::now() < deadline, "no tool answer");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn answer_value(answer: &Value) -> Value {
    serde_json::from_str(answer["value"].as_str().unwrap()).unwrap()
}

/// The approval id a trigger tool answered with, after checking it saved nothing.
fn pending_id(answer: &Value) -> String {
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["result"]["status"], "pending_approval", "{answer}");
    answer["result"]["approval_id"].as_str().unwrap().to_owned()
}

/// Approves a request as the space's owner and returns the answer.
async fn approve(app: &TestApp, id: &str) -> Value {
    let (status, body) = app
        .call("POST", &format!("/api/v1/approvals/{id}/approve"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn triggers_of(app: &TestApp, agent: &str) -> Vec<Value> {
    let (_, triggers) = app
        .call("GET", &format!("/api/v1/agents/{agent}/triggers"), None)
        .await;
    triggers.as_array().unwrap().clone()
}

#[tokio::test]
async fn agents_set_their_description_and_schedules() {
    let app = test_app().await;
    let id = app.create_agent().await;
    let (_, agent) = app.call("GET", &format!("/api/v1/agents/{id}"), None).await;
    assert_eq!(agent["description"], "");
    assert_eq!(
        agent["avatar"],
        json!({"style": "bottts-neutral", "seed": id})
    );
    app.wait_for(&id, is_state("running")).await;

    // The tool call is answered by the server and never shown as a question.
    let path = format!("/api/v1/agents/{id}/messages");
    app.call("POST", &path, Some(json!({"message": "describe"})))
        .await;
    let answers = wait_for_answers(&app, &id, 1).await;
    assert_eq!(answers[0]["id"], "tool-1");
    let answer = answer_value(&answers[0]);
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["result"]["description"], "Watches the weather");
    let agent = app.wait_for(&id, |status| status["busy"] == false).await;
    assert_eq!(agent["description"], "Watches the weather");
    assert_eq!(agent["status"]["pending_input"], json!([]));

    app.call("POST", &path, Some(json!({"message": "schedule"})))
        .await;
    let answers = wait_for_answers(&app, &id, 2).await;
    let approval = pending_id(&answer_value(&answers[1]));
    assert_eq!(triggers_of(&app, &id).await, Vec::<Value>::new());
    let (_, pending) = app.call("GET", &app.s("/approvals"), None).await;
    assert_eq!(pending[0]["id"], approval.as_str());
    assert_eq!(pending[0]["summary"], "create the schedule “Digest”");
    assert_eq!(
        pending[0]["fields"][2],
        json!({"label": "Schedule", "before": null, "after": "0 9 * * Mon-Fri (Europe/Rome)"})
    );
    approve(&app, &approval).await;
    let triggers = triggers_of(&app, &id).await;
    assert_eq!(triggers[0]["name"], "Digest");
    assert_eq!(triggers[0]["schedule"], "0 9 * * Mon-Fri");
    assert_eq!(triggers[0]["timezone"], "Europe/Rome");
    assert!(triggers[0]["next_run_at"].is_i64());
}

#[tokio::test]
async fn agents_change_only_their_own_schedules() {
    let app = test_app().await;
    let id = app.create_agent().await;
    let other = app.create_agent().await;

    let created = tool(
        &app,
        &id,
        json!({"tool": "create_schedule", "params": {"name": "Ping", "message": "ping", "schedule": "*/5 * * * *"}}),
    )
    .await;
    let approved = approve(&app, &pending_id(&created)).await;
    assert_eq!(approved["approval"]["status"], "approved", "{approved}");
    let schedule = triggers_of(&app, &id).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let paused = tool(
        &app,
        &id,
        json!({"tool": "update_schedule", "params": {"id": schedule, "enabled": false}}),
    )
    .await;
    let (_, pending) = app.call("GET", &app.s("/approvals"), None).await;
    assert_eq!(pending[0]["summary"], "pause the schedule “Ping”");
    assert_eq!(
        pending[0]["fields"].as_array().unwrap().last().unwrap(),
        &json!({"label": "State", "before": "On", "after": "Paused"})
    );
    approve(&app, &pending_id(&paused)).await;
    let trigger = &triggers_of(&app, &id).await[0];
    assert_eq!(trigger["enabled"], false);
    assert_eq!(trigger["next_run_at"], Value::Null);
    let unchanged = tool(
        &app,
        &id,
        json!({"tool": "update_schedule", "params": {"id": schedule, "enabled": false}}),
    )
    .await;
    assert_eq!(unchanged["ok"], false, "{unchanged}");

    // Another agent cannot see it, and the schedule tools refuse webhooks.
    let foreign = tool(
        &app,
        &other,
        json!({"tool": "delete_schedule", "params": {"id": schedule}}),
    )
    .await;
    assert_eq!(
        foreign,
        json!({"ok": false, "error": "There is no such trigger."})
    );
    let (status, webhook) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{id}/triggers"),
            Some(json!({"name": "Hook", "kind": "webhook"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let webhook = webhook["trigger"]["id"].as_str().unwrap();
    let refused = tool(
        &app,
        &id,
        json!({"tool": "delete_schedule", "params": {"id": webhook}}),
    )
    .await;
    assert_eq!(refused["ok"], false);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("delete_webhook")
    );

    let listed = tool(&app, &id, json!({"tool": "list_triggers", "params": {}})).await;
    assert_eq!(listed["result"].as_array().unwrap().len(), 2);
    let deleted = tool(
        &app,
        &id,
        json!({"tool": "delete_schedule", "params": {"id": schedule}}),
    )
    .await;
    approve(&app, &pending_id(&deleted)).await;
    assert_eq!(triggers_of(&app, &id).await.len(), 1);
    let bad = tool(
        &app,
        &id,
        json!({"tool": "create_schedule", "params": {"name": "Bad", "message": "x", "schedule": "every day"}}),
    )
    .await;
    assert_eq!(bad["ok"], false);
}

#[tokio::test]
async fn agents_and_people_set_profiles() {
    let app = test_app().await;
    let id = app.create_agent().await;

    let avatar = tool(
        &app,
        &id,
        json!({"tool": "set_avatar", "params": {"style": "pixelbot"}}),
    )
    .await;
    assert_eq!(
        avatar["result"]["avatar"],
        json!({"style": "pixelbot", "seed": id})
    );
    let unknown = tool(
        &app,
        &id,
        json!({"tool": "set_avatar", "params": {"style": "comic"}}),
    )
    .await;
    assert_eq!(unknown["ok"], false);
    let long = tool(
        &app,
        &id,
        json!({"tool": "set_description", "params": {"description": "x".repeat(501)}}),
    )
    .await;
    assert_eq!(long["ok"], false);
    let profile = tool(&app, &id, json!({"tool": "get_profile", "params": {}})).await;
    assert_eq!(profile["result"]["name"], "Scout");
    assert_eq!(profile["result"]["avatar_styles"][0], "bottts-neutral");

    let (status, agent) = app
        .call(
            "PATCH",
            &format!("/api/v1/agents/{id}"),
            Some(json!({"description": " Reads mail ", "avatar": {"style": "glass", "seed": "blue"}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{agent}");
    assert_eq!(agent["description"], "Reads mail");
    assert_eq!(agent["avatar"], json!({"style": "glass", "seed": "blue"}));
    let (status, problem) = app
        .call(
            "PATCH",
            &format!("/api/v1/agents/{id}"),
            Some(json!({"avatar": {"style": "glass", "seed": ""}})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "invalid_avatar");
}

#[tokio::test]
async fn agents_watch_only_what_they_can_reach() {
    let app = test_app().await;
    let id = app.create_agent().await;
    let call = |params: Value| json!({"tool": "create_watch", "params": params});

    // Files and commands need the agent's computer.
    let refused = tool(
        &app,
        &id,
        call(json!({"name": "Logs", "message": "Read the new logs.", "source": "files", "target": "/var/log"})),
    )
    .await;
    assert_eq!(refused["ok"], false);
    assert!(
        refused["error"].as_str().unwrap().contains("computer"),
        "{refused}"
    );

    // Only connectors the agent uses, named by slug.
    let (status, connector) = app
        .call(
            "POST",
            &app.s("/connectors"),
            Some(
                json!({"name": "Drive", "url": "https://mcp.example.com/mcp", "auth_kind": "none"}),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{connector}");
    let (slug, connector_id) = (
        connector["slug"].as_str().unwrap().to_owned(),
        connector["id"].as_str().unwrap().to_owned(),
    );
    let drive = call(json!({
        "name": "Drive",
        "message": "A file changed.",
        "source": "tool",
        "target": "list_files",
        "connector": slug,
        "arguments": {"folder": "inbox"},
        "fields": ["id", "modifiedTime"],
    }));
    let refused = tool(&app, &id, drive.clone()).await;
    assert_eq!(refused["ok"], false, "{refused}");
    let (status, _) = app
        .call(
            "PUT",
            &format!("/api/v1/agents/{id}/connectors"),
            Some(json!({"connector_ids": [connector_id]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let created = tool(&app, &id, drive).await;
    approve(&app, &pending_id(&created)).await;
    let created = &triggers_of(&app, &id).await[0];
    let watch = &created["watch"];
    assert_eq!(watch["connector_id"], connector_id.as_str());
    assert_eq!(watch["arguments"], json!({"folder": "inbox"}));
    assert_eq!(watch["interval_minutes"], 15);
    let watch_id = created["id"].as_str().unwrap().to_owned();

    // Updates keep what they leave out.
    let updated = tool(
        &app,
        &id,
        json!({"tool": "update_watch", "params": {"id": watch_id, "interval_minutes": 60}}),
    )
    .await;
    approve(&app, &pending_id(&updated)).await;
    let updated = &triggers_of(&app, &id).await[0];
    assert_eq!(updated["watch"]["interval_minutes"], 60);
    assert_eq!(updated["watch"]["target"], "list_files");
    assert_eq!(updated["watch"]["fields"], json!(["id", "modifiedTime"]));

    // Schedule tools refuse watches, and the other way round.
    let wrong = tool(
        &app,
        &id,
        json!({"tool": "delete_schedule", "params": {"id": watch_id}}),
    )
    .await;
    assert!(
        wrong["error"].as_str().unwrap().contains("delete_watch"),
        "{wrong}"
    );
    let deleted = tool(
        &app,
        &id,
        json!({"tool": "delete_watch", "params": {"id": watch_id}}),
    )
    .await;
    approve(&app, &pending_id(&deleted)).await;
    assert_eq!(triggers_of(&app, &id).await, Vec::<Value>::new());
}

#[tokio::test]
async fn agents_message_each_other() {
    let app = test_app().await;
    let scout = app.create_agent().await;
    let (status, writer) = app
        .call(
            "POST",
            &app.s("/agents"),
            Some(json!({
                "name": "Writer",
                "description": "Drafts blog posts.",
                "model": "anthropic/claude-sonnet-5-5",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{writer}");
    let writer = writer["id"].as_str().unwrap().to_owned();
    app.wait_for(&scout, is_state("running")).await;
    app.wait_for(&writer, is_state("running")).await;

    // Each agent sees the others, with their descriptions, but not itself.
    let listed = tool(&app, &scout, json!({"tool": "list_agents", "params": {}})).await;
    assert_eq!(
        listed["result"],
        json!([{"id": writer, "name": "Writer", "description": "Drafts blog posts.", "running": true}]),
    );

    // A message by name arrives with a header naming the sender, who can be answered by id.
    let sent = tool(
        &app,
        &scout,
        json!({"tool": "send_message", "params": {"to": "writer", "message": "Draft a post on tides."}}),
    )
    .await;
    assert_eq!(sent["ok"], true, "{sent}");
    assert_eq!(sent["result"]["to"], writer.as_str());
    let prompts = app.wait_for_prompts(&writer, 1).await;
    let text = prompts[0]["message"].as_str().unwrap();
    assert!(
        text.starts_with(&format!("[message from agent \"Scout\" ({scout}).")),
        "{text}"
    );
    assert!(text.ends_with("\nDraft a post on tides."), "{text}");
    let reply = tool(
        &app,
        &writer,
        json!({"tool": "send_message", "params": {"to": scout, "message": "Done."}}),
    )
    .await;
    assert_eq!(reply["ok"], true, "{reply}");
    app.wait_for_prompts(&scout, 1).await;

    // Unknown agents, oneself and empty messages are refused.
    for (to, message, needle) in [
        ("Nobody", "hi", "list_agents"),
        ("Scout", "hi", "That is you"),
        ("Writer", "  ", "Write a message"),
    ] {
        let refused = tool(
            &app,
            &scout,
            json!({"tool": "send_message", "params": {"to": to, "message": message}}),
        )
        .await;
        assert_eq!(refused["ok"], false, "{refused}");
        assert!(
            refused["error"].as_str().unwrap().contains(needle),
            "{refused}"
        );
    }

    // A stopped agent does not receive messages, and the sender is told so.
    let (status, _) = app
        .call("POST", &format!("/api/v1/agents/{writer}/stop"), None)
        .await;
    assert!(status.is_success());
    let stopped = tool(
        &app,
        &scout,
        json!({"tool": "send_message", "params": {"to": writer, "message": "Still there?"}}),
    )
    .await;
    assert!(
        stopped["error"].as_str().unwrap().contains("is stopped"),
        "{stopped}"
    );
    assert_eq!(app.prompts(&writer).len(), 1);
}

#[tokio::test]
async fn agents_keep_memories_in_their_own_file() {
    let app = test_app().await;
    let id = app.create_agent().await;
    let other = app.create_agent().await;
    app.wait_for(&id, is_state("running")).await;
    let file = app.dir.path().join("agents").join(&id).join("memories.db");
    let instructions = app
        .dir
        .path()
        .join("agents")
        .join(&id)
        .join("home/instructions.md");
    assert!(
        std::fs::read_to_string(&instructions)
            .unwrap()
            .contains("You have no memories yet.")
    );
    assert!(!file.exists());

    let saved = tool(
        &app,
        &id,
        json!({"tool": "remember", "params": {"content": "The person deploys on Fridays.", "pinned": true}}),
    )
    .await;
    assert_eq!(saved["ok"], true, "{saved}");
    let memory_id = saved["result"]["id"].as_str().unwrap().to_owned();
    assert!(file.exists());
    let empty = tool(
        &app,
        &id,
        json!({"tool": "remember", "params": {"content": "  "}}),
    )
    .await;
    assert_eq!(empty["ok"], false, "{empty}");

    let found = tool(
        &app,
        &id,
        json!({"tool": "recall", "params": {"query": "deploying"}}),
    )
    .await;
    assert_eq!(found["result"][0]["id"], memory_id.as_str(), "{found}");
    let elsewhere = tool(
        &app,
        &other,
        json!({"tool": "recall", "params": {"query": "deploy"}}),
    )
    .await;
    assert_eq!(elsewhere["result"], json!([]), "{elsewhere}");
    let theirs = tool(
        &app,
        &other,
        json!({"tool": "forget", "params": {"id": memory_id}}),
    )
    .await;
    assert_eq!(theirs["ok"], false, "{theirs}");

    let updated = tool(
        &app,
        &id,
        json!({"tool": "update_memory", "params": {"id": memory_id, "content": "The person deploys on Thursdays."}}),
    )
    .await;
    assert_eq!(updated["result"]["pinned"], true, "{updated}");

    // People read them; the system prompt lists them at the next start.
    let (status, listed) = app
        .call(
            "GET",
            &format!("/api/v1/agents/{id}/memories?query=thursday"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed[0]["content"], "The person deploys on Thursdays.");
    app.agents.restart(&id).await;
    let expected = format!("- [{memory_id}] (pinned) The person deploys on Thursdays.");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&instructions)
        .unwrap_or_default()
        .contains(&expected)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "memories not in the prompt"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let forgotten = tool(
        &app,
        &id,
        json!({"tool": "forget", "params": {"id": memory_id}}),
    )
    .await;
    assert_eq!(forgotten["ok"], true, "{forgotten}");
    let (_, listed) = app
        .call("GET", &format!("/api/v1/agents/{id}/memories"), None)
        .await;
    assert_eq!(listed, json!([]));

    // Deleting the agent deletes its memories.
    let (status, _) = app
        .call("DELETE", &format!("/api/v1/agents/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!file.exists());
}
