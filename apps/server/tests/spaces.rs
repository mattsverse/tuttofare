//! Spaces: membership, roles, invites, and agents that only reach their own space.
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

use axum::http::StatusCode;
use common::{TestApp, is_state, test_app};
use serde_json::{Value, json};
use tuttofare_server::agents::tools;

async fn tool(app: &TestApp, agent: &str, call: Value) -> Value {
    tools::run(&app.agents, agent, &call.to_string()).await
}

/// Makes a space called `name` owned by the first user and returns its id.
async fn create_space(app: &TestApp, name: &str) -> String {
    let (status, space) = app
        .call("POST", "/api/v1/spaces", Some(json!({"name": name})))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{space}");
    assert_eq!(space["role"], "owner");
    space["id"].as_str().unwrap().to_owned()
}

/// An invite link to `space`.
async fn invite(app: &TestApp, space: &str, role: &str) -> String {
    let (status, created) = app
        .call(
            "POST",
            &format!("/api/v1/spaces/{space}/invites"),
            Some(json!({"role": role})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["url"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn the_first_user_gets_a_personal_space() {
    let app = test_app().await;
    let (_, spaces) = app.call("GET", "/api/v1/spaces", None).await;
    assert_eq!(spaces.as_array().unwrap().len(), 1);
    assert_eq!(spaces[0]["name"], "Personal");
    assert_eq!(spaces[0]["role"], "owner");
    assert_eq!(spaces[0]["member_count"], 1);

    let team = create_space(&app, "Team").await;
    let (status, _) = app
        .call(
            "PATCH",
            &format!("/api/v1/spaces/{team}"),
            Some(json!({"name": "Crew"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, spaces) = app.call("GET", "/api/v1/spaces", None).await;
    let names: Vec<&str> = spaces
        .as_array()
        .unwrap()
        .iter()
        .map(|space| space["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Crew", "Personal"]);
}

#[tokio::test]
async fn invites_bring_in_members_with_their_role() {
    let app = test_app().await;
    let team = create_space(&app, "Team").await;
    let url = invite(&app, &team, "member").await;
    assert!(
        url.starts_with("http://127.0.0.1:8888/invite?token="),
        "{url}"
    );
    let token = url.split_once("token=").unwrap().1;

    let (status, preview) = app
        .call_as(
            "",
            "GET",
            &format!("/api/v1/invites/preview?token={token}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["space_name"], "Team");
    assert_eq!(preview["role"], "member");
    assert_eq!(preview["invited_by"], "A");

    let bob = app.sign_up(&url, "b@example.com").await;
    // The link works once.
    let (status, _) = app
        .call_as(
            "",
            "GET",
            &format!("/api/v1/invites/preview?token={token}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Bob sees only the space he joined.
    let (_, spaces) = app.call_as(&bob, "GET", "/api/v1/spaces", None).await;
    assert_eq!(spaces.as_array().unwrap().len(), 1);
    assert_eq!(spaces[0]["id"], team.as_str());
    assert_eq!(spaces[0]["role"], "member");
    let (_, members) = app
        .call_as(&bob, "GET", &format!("/api/v1/spaces/{team}/members"), None)
        .await;
    assert_eq!(members.as_array().unwrap().len(), 2);

    // A member uses the space but does not manage it.
    let space = |path: &str| format!("/api/v1/spaces/{team}{path}");
    for (method, path, body) in [
        ("GET", space("/secrets"), None),
        (
            "PUT",
            space("/secrets/ANTHROPIC_API_KEY"),
            Some(json!({"value": "x"})),
        ),
        (
            "POST",
            space("/connectors"),
            Some(
                json!({"name": "Docs", "url": "https://mcp.example.com/mcp", "auth_kind": "none"}),
            ),
        ),
        ("POST", space("/invites"), Some(json!({}))),
        (
            "PATCH",
            format!("/api/v1/spaces/{team}"),
            Some(json!({"name": "Mine"})),
        ),
    ] {
        let (status, _) = app.call_as(&bob, method, &path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }
    for path in [space("/agents"), space("/connectors"), space("/providers")] {
        let (status, _) = app.call_as(&bob, "GET", &path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    // The owner's personal space stays hidden.
    let (status, _) = app.call_as(&bob, "GET", &app.s("/agents"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // An owner can promote him; then he manages the space too.
    let bob_id = members[1]["user_id"].as_str().unwrap().to_owned();
    let (status, _) = app
        .call(
            "PATCH",
            &format!("/api/v1/spaces/{team}/members/{bob_id}"),
            Some(json!({"role": "owner"})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app.call_as(&bob, "GET", &space("/secrets"), None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_space_keeps_an_owner() {
    let app = test_app().await;
    let team = create_space(&app, "Team").await;
    let (_, me) = app.call("GET", "/api/v1/auth/me", None).await;
    let me = me["id"].as_str().unwrap();
    let path = format!("/api/v1/spaces/{team}/members/{me}");

    let (status, problem) = app
        .call("PATCH", &path, Some(json!({"role": "member"})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "last_owner");
    let (status, _) = app.call("DELETE", &path, None).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A member can leave.
    let bob = app
        .sign_up(&invite(&app, &team, "member").await, "b@example.com")
        .await;
    let (_, bob_me) = app.call_as(&bob, "GET", "/api/v1/auth/me", None).await;
    let bob_id = bob_me["id"].as_str().unwrap();
    let (status, _) = app
        .call_as(
            &bob,
            "DELETE",
            &format!("/api/v1/spaces/{team}/members/{bob_id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app
        .call_as(&bob, "GET", &format!("/api/v1/spaces/{team}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn agents_reach_only_their_own_space() {
    let app = test_app().await;
    let scout = app.create_agent().await;
    let team = create_space(&app, "Team").await;
    app.call(
        "PUT",
        &format!("/api/v1/spaces/{team}/secrets/ANTHROPIC_API_KEY"),
        Some(json!({"value": "sk-test"})),
    )
    .await;
    let (status, writer) = app
        .call(
            "POST",
            &format!("/api/v1/spaces/{team}/agents"),
            Some(json!({"name": "Writer", "model": "anthropic/claude-sonnet-5-5"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{writer}");
    assert_eq!(writer["space_id"], team.as_str());
    let writer = writer["id"].as_str().unwrap().to_owned();
    app.wait_for(&scout, is_state("running")).await;
    app.wait_for(&writer, is_state("running")).await;

    // Each space lists only its own agents, for people and for agents.
    let (_, listed) = app.call("GET", &app.s("/agents"), None).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let listed = tool(&app, &scout, json!({"tool": "list_agents", "params": {}})).await;
    assert_eq!(listed["result"], json!([]));

    // Messages across spaces are refused, by name and by id.
    for to in ["Writer", writer.as_str()] {
        let refused = tool(
            &app,
            &scout,
            json!({"tool": "send_message", "params": {"to": to, "message": "hi"}}),
        )
        .await;
        assert_eq!(refused["ok"], false, "{refused}");
        assert!(
            refused["error"]
                .as_str()
                .unwrap()
                .contains("There is no agent"),
            "{refused}"
        );
    }
    assert_eq!(app.prompts(&writer).len(), 0);

    // A space with agents cannot be deleted.
    let (status, problem) = app
        .call("DELETE", &format!("/api/v1/spaces/{team}"), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "space_has_agents");
    let (status, _) = app
        .call("DELETE", &format!("/api/v1/agents/{writer}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app
        .call("DELETE", &format!("/api/v1/spaces/{team}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn connectors_belong_to_one_space() {
    let app = test_app().await;
    let scout = app.create_agent().await;
    let team = create_space(&app, "Team").await;
    let (status, connector) = app
        .call(
            "POST",
            &format!("/api/v1/spaces/{team}/connectors"),
            Some(
                json!({"name": "Docs", "url": "https://mcp.example.com/mcp", "auth_kind": "none"}),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{connector}");
    // An agent of another space cannot use it.
    let (status, problem) = app
        .call(
            "PUT",
            &format!("/api/v1/agents/{scout}/connectors"),
            Some(json!({"connector_ids": [connector["id"]]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "unknown_connector");
}
