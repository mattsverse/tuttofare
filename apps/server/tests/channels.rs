//! Chat channels: agents' bots on Telegram, Discord and Slack, people linking their accounts and
//! picking agents, and answers going back to the chat they came from.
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
use common::fake_chat::{DISCORD_TOKEN, SLACK_APP_TOKEN, SLACK_BOT_TOKEN, TELEGRAM_TOKEN};
use common::{TestApp, is_state, test_app};
use serde_json::{Value, json};

async fn running_agent(app: &TestApp) -> String {
    let id = app.create_agent().await;
    app.wait_for(&id, is_state("running")).await;
    id
}

/// Gives the agent a bot and waits until it is connected.
async fn connect(app: &TestApp, agent: &str, kind: &str, body: Value) -> Value {
    let (status, channel) = app
        .call(
            "PUT",
            &format!("/api/v1/agents/{agent}/channels/{kind}"),
            Some(body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{channel}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let (_, listed) = app
            .call("GET", &format!("/api/v1/agents/{agent}/channels"), None)
            .await;
        let found = listed["channels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|channel| channel["kind"] == kind)
            .cloned()
            .unwrap();
        if found["state"] == "connected" {
            return channel;
        }
        assert!(tokio::time::Instant::now() < deadline, "{found}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn link_code(app: &TestApp, cookie: &str) -> String {
    let (status, code) = app
        .call_as(cookie, "POST", "/api/v1/chat-accounts/link-code", None)
        .await;
    assert_eq!(status, StatusCode::CREATED, "{code}");
    code["code"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn telegram_links_people_and_answers_them() {
    let app = test_app().await;
    let agent = running_agent(&app).await;
    let channel = connect(&app, &agent, "telegram", json!({"token": TELEGRAM_TOKEN})).await;
    assert_eq!(channel["bot_name"], "@scout_bot");
    assert_eq!(channel["bot_url"], "https://t.me/scout_bot");

    // Strangers get pointed at linking, and nothing reaches the agent.
    app.chat.telegram(7, "hello?");
    app.chat
        .wait_sent("7", "linked their Telegram account")
        .await;
    assert_eq!(app.prompts(&agent), Vec::<Value>::new());

    // Telegram's deep link sends `/start <code>` without the dash.
    let code = link_code(&app, &app.cookie).await.replace('-', "");
    app.chat.telegram(7, &format!("/start {code}"));
    app.chat.wait_sent("7", "Say hi to Scout").await;
    let (_, accounts) = app.call("GET", "/api/v1/chat-accounts", None).await;
    assert_eq!(accounts[0]["kind"], "telegram");
    assert_eq!(accounts[0]["display_name"], "@ann");
    // Linking through an agent's bot picks that agent.
    let (_, listed) = app
        .call("GET", &format!("/api/v1/agents/{agent}/channels"), None)
        .await;
    assert_eq!(listed["picked"], true);

    // The code works once.
    app.chat.telegram(8, &format!("/start {code}"));
    app.chat.wait_sent("8", "wrong or has expired").await;

    app.chat.telegram(7, "hello");
    let prompts = app.wait_for_prompts(&agent, 1).await;
    let prompt = prompts[0]["message"].as_str().unwrap();
    assert!(
        prompt.starts_with("[telegram message from A <a@example.com>, ref "),
        "{prompt}"
    );
    assert!(prompt.ends_with("]\nhello"), "{prompt}");
    // Fake pi echoes the prompt; the echo goes back to the chat.
    app.chat.wait_sent("7", "echo: [telegram message").await;
}

#[tokio::test]
async fn a_chats_messages_are_handled_in_order() {
    let app = test_app().await;
    let agent = running_agent(&app).await;
    connect(&app, &agent, "telegram", json!({"token": TELEGRAM_TOKEN})).await;
    let code = link_code(&app, &app.cookie).await;
    // The link and the first message arrive in one poll: the message must see the link.
    app.chat.telegram_batch(7, &[&code, "hello"]);
    app.chat.wait_sent("7", "Say hi to Scout").await;
    let prompts = app.wait_for_prompts(&agent, 1).await;
    assert!(prompts[0]["message"].as_str().unwrap().ends_with("hello"));
    assert!(
        !app.chat
            .sent()
            .iter()
            .any(|sent| sent.text.contains("I only answer people who linked")),
        "{:?}",
        app.chat.sent()
    );
}

#[tokio::test]
async fn people_only_hear_from_agents_they_picked() {
    let app = test_app().await;
    let agent = running_agent(&app).await;
    connect(&app, &agent, "telegram", json!({"token": TELEGRAM_TOKEN})).await;
    let code = link_code(&app, &app.cookie).await;
    app.chat.telegram(7, &code);
    app.chat.wait_sent("7", "Say hi to Scout").await;

    let (status, _) = app
        .call(
            "PUT",
            &format!("/api/v1/agents/{agent}/chat-pick"),
            Some(json!({"picked": false})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    app.chat.telegram(7, "still there?");
    app.chat
        .wait_sent("7", "You have not picked Scout to talk to on Telegram")
        .await;
    assert_eq!(app.prompts(&agent), Vec::<Value>::new());

    // Unlinking makes them a stranger again.
    app.call(
        "PUT",
        &format!("/api/v1/agents/{agent}/chat-pick"),
        Some(json!({"picked": true})),
    )
    .await;
    let (status, _) = app
        .call("DELETE", "/api/v1/chat-accounts/telegram", None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    app.chat.telegram(7, "and now?");
    app.chat
        .wait_sent("7", "I only answer people who linked")
        .await;
    assert_eq!(app.prompts(&agent), Vec::<Value>::new());
}

#[tokio::test]
async fn stopped_agents_say_so() {
    let app = test_app().await;
    let agent = running_agent(&app).await;
    connect(&app, &agent, "telegram", json!({"token": TELEGRAM_TOKEN})).await;
    let code = link_code(&app, &app.cookie).await;
    app.chat.telegram(7, &format!("link {code}"));
    app.chat.wait_sent("7", "Say hi").await;
    app.call("POST", &format!("/api/v1/agents/{agent}/stop"), None)
        .await;
    app.wait_for(&agent, is_state("stopped")).await;
    app.chat.telegram(7, "hello");
    app.chat.wait_sent("7", "Scout is stopped").await;
}

#[tokio::test]
async fn bad_tokens_and_shared_bots_are_refused() {
    let app = test_app().await;
    let agent = running_agent(&app).await;
    let (status, problem) = app
        .call(
            "PUT",
            &format!("/api/v1/agents/{agent}/channels/telegram"),
            Some(json!({"token": "123:bad"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "channel_rejected");
    assert_eq!(problem["detail"], "Telegram rejected the token.");

    let (status, problem) = app
        .call(
            "PUT",
            &format!("/api/v1/agents/{agent}/channels/slack"),
            Some(json!({"token": SLACK_BOT_TOKEN})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    assert!(
        problem["detail"]
            .as_str()
            .unwrap()
            .contains("app-level token"),
        "{problem}"
    );

    connect(&app, &agent, "telegram", json!({"token": TELEGRAM_TOKEN})).await;
    let (_, other) = app
        .call(
            "POST",
            &app.s("/agents"),
            Some(json!({"name": "Other", "model": "anthropic/claude-sonnet-5-5"})),
        )
        .await;
    let other = other["id"].as_str().unwrap();
    let (status, problem) = app
        .call(
            "PUT",
            &format!("/api/v1/agents/{other}/channels/telegram"),
            Some(json!({"token": TELEGRAM_TOKEN})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "bot_in_use");

    let (status, _) = app
        .call(
            "DELETE",
            &format!("/api/v1/agents/{agent}/channels/telegram"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, listed) = app
        .call("GET", &format!("/api/v1/agents/{agent}/channels"), None)
        .await;
    assert_eq!(listed["channels"], json!([]));
}

#[tokio::test]
async fn other_spaces_cannot_touch_an_agents_bots() {
    let app = test_app().await;
    let agent = running_agent(&app).await;
    let (_, invite) = app
        .call("POST", &app.s("/invites"), Some(json!({"role": "member"})))
        .await;
    let member = app
        .sign_up(invite["url"].as_str().unwrap(), "b@example.com")
        .await;
    // B leaves the space; they keep their account.
    let (_, me) = app.call_as(&member, "GET", "/api/v1/auth/me", None).await;
    let b = me["id"].as_str().unwrap();
    app.call("DELETE", &app.s(&format!("/members/{b}")), None)
        .await;
    let (status, _) = app
        .call_as(
            &member,
            "GET",
            &format!("/api/v1/agents/{agent}/channels"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Linked, but not in the agent's space: the bot passes nothing on.
    connect(&app, &agent, "telegram", json!({"token": TELEGRAM_TOKEN})).await;
    let code = link_code(&app, &member).await;
    app.chat.telegram(9, &code);
    app.chat
        .wait_sent("9", "Pick the agents you want to talk to")
        .await;
    app.chat.telegram(9, "hi");
    app.chat.wait_sent("9", "a space you are not in").await;
    assert_eq!(app.prompts(&agent), Vec::<Value>::new());
}

#[tokio::test]
async fn discord_answers_direct_messages() {
    let app = test_app().await;
    let agent = running_agent(&app).await;
    let channel = connect(&app, &agent, "discord", json!({"token": DISCORD_TOKEN})).await;
    assert_eq!(channel["bot_name"], "scout");
    let code = link_code(&app, &app.cookie).await;
    app.chat.discord("u1", &format!("link {code}"));
    app.chat.wait_sent("dm-u1", "Say hi to Scout").await;
    app.chat.discord("u1", "hello");
    let prompts = app.wait_for_prompts(&agent, 1).await;
    assert!(
        prompts[0]["message"]
            .as_str()
            .unwrap()
            .starts_with("[discord message from A")
    );
    let sent = app.chat.wait_sent("dm-u1", "echo: [discord message").await;
    assert_eq!(sent.platform, "discord");
}

#[tokio::test]
async fn slack_answers_direct_messages() {
    let app = test_app().await;
    let agent = running_agent(&app).await;
    let channel = connect(
        &app,
        &agent,
        "slack",
        json!({"token": SLACK_BOT_TOKEN, "app_token": SLACK_APP_TOKEN}),
    )
    .await;
    assert_eq!(channel["bot_name"], "@scout in Acme");
    let code = link_code(&app, &app.cookie).await;
    app.chat.slack("U1", &code);
    app.chat.wait_sent("D-U1", "Say hi to Scout").await;
    assert!(!app.chat.slack_acks.lock().unwrap().is_empty());
    app.chat.slack("U1", "hello");
    app.wait_for_prompts(&agent, 1).await;
    let sent = app.chat.wait_sent("D-U1", "echo: [slack message").await;
    assert_eq!(sent.platform, "slack");
    // Slack's escapes go out with the text.
    assert!(sent.text.contains("&lt;a@example.com&gt;"), "{}", sent.text);
}

#[tokio::test]
async fn deleting_an_agent_disconnects_its_bots() {
    let app = test_app().await;
    let agent = running_agent(&app).await;
    connect(&app, &agent, "telegram", json!({"token": TELEGRAM_TOKEN})).await;
    let (status, _) = app
        .call("DELETE", &format!("/api/v1/agents/{agent}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The same bot can serve a new agent.
    let other = running_agent(&app).await;
    connect(&app, &other, "telegram", json!({"token": TELEGRAM_TOKEN})).await;
}
