//! A space reading its secrets from Infisical, against `tests/common/fake_infisical.rs`: the only
//! source, read-only, and agents do not start without it.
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
use common::fake_infisical::{CLIENT_SECRET, FakeInfisical};
use common::{TestApp, is_state, test_app};
use serde_json::{Value, json};
use tuttofare_server::agents::tools;

fn names(list: &Value, field: &str) -> Vec<String> {
    list[field]
        .as_array()
        .unwrap()
        .iter()
        .map(|secret| secret["name"].as_str().unwrap().to_owned())
        .collect()
}

async fn connect(app: &TestApp, body: Value) -> (StatusCode, Value) {
    app.call("PUT", &app.s("/secret-source"), Some(body)).await
}

fn read(app: &TestApp, agent_id: &str, file: &str) -> String {
    std::fs::read_to_string(
        app.dir
            .path()
            .join("agents")
            .join(agent_id)
            .join("home")
            .join(file),
    )
    .unwrap()
}

/// An Infisical folder with usable, refused and imported secrets.
async fn infisical() -> FakeInfisical {
    let infisical = FakeInfisical::start().await;
    infisical.set("ANTHROPIC_API_KEY", "sk-from-infisical");
    infisical.set("PATH", "/evil");
    infisical.set("lower_case", "x");
    infisical.set("HIDDEN", "x");
    infisical.set_imported("LOCAL_API_KEY", "sk-imported");
    // The folder's own value wins over an imported one.
    infisical.set_imported("ANTHROPIC_API_KEY", "sk-shadowed");
    infisical
}

#[tokio::test]
async fn connecting_infisical_makes_it_the_only_source() {
    let app = test_app().await;
    let infisical = infisical().await;
    app.put_secret("OTHER_KEY", "x").await;
    let (status, source) = app.call("GET", &app.s("/secret-source"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(source["kind"], "local");

    // Settings Infisical refuses are not saved.
    let mut wrong = infisical.source();
    wrong["client_secret"] = json!("wrong");
    let (status, problem) = connect(&app, wrong).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "secret_source_rejected");
    assert!(
        problem["detail"]
            .as_str()
            .unwrap()
            .contains("client ID or secret (401 Unauthorized)"),
        "{problem}"
    );
    assert!(
        !problem.to_string().contains("Invalid credentials"),
        "Infisical's own text is not passed on: {problem}"
    );
    let mut wrong = infisical.source();
    wrong["secret_path"] = json!("/elsewhere");
    let (status, problem) = connect(&app, wrong).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "secret_source_rejected");
    let mut missing = infisical.source();
    missing.as_object_mut().unwrap().remove("client_secret");
    let (status, problem) = connect(&app, missing).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "invalid_secret_source");

    // Connecting replaces the space's local secrets.
    let (status, connected) = connect(&app, infisical.source()).await;
    assert_eq!(status, StatusCode::OK, "{connected}");
    assert_eq!(connected["deleted_local_secrets"], 1);
    assert_eq!(connected["source"]["kind"], "infisical");
    assert_eq!(connected["source"]["infisical"]["secret_path"], "/agents");
    assert!(!connected.to_string().contains(CLIENT_SECRET));
    let (_, source) = app.call("GET", &app.s("/secret-source"), None).await;
    assert!(!source.to_string().contains(CLIENT_SECRET));

    let (status, list) = app.call("GET", &app.s("/secrets"), None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["source"], "infisical");
    assert_eq!(
        names(&list, "secrets"),
        ["ANTHROPIC_API_KEY", "LOCAL_API_KEY"]
    );
    assert_eq!(names(&list, "skipped"), ["HIDDEN", "PATH", "lower_case"]);
    assert!(!list.to_string().contains("sk-"), "{list}");
    assert_eq!(list["secrets"][0]["updated_at"], 1_793_613_600_000_i64);
    assert!(list["secrets"][1]["updated_at"].is_null());

    // Read-only.
    let (status, problem) = app
        .call(
            "PUT",
            &app.s("/secrets/NEW_KEY"),
            Some(json!({"value": "x"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "read_only_secret_source");
    let (status, _) = app
        .call("DELETE", &app.s("/secrets/ANTHROPIC_API_KEY"), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Another address or identity needs the client secret again: the stored one stays with the
    // address it was entered for.
    for (field, value) in [
        ("site_url", "http://127.0.0.1:9"),
        ("client_id", "someone-else"),
    ] {
        let mut moved = infisical.source();
        moved.as_object_mut().unwrap().remove("client_secret");
        moved[field] = json!(value);
        let (status, problem) = connect(&app, moved).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}");
        assert_eq!(problem["code"], "invalid_secret_source", "{field}");
    }

    // Changing the settings keeps the stored client secret when it is omitted.
    let mut same = infisical.source();
    same.as_object_mut().unwrap().remove("client_secret");
    let (status, changed) = connect(&app, same).await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    assert_eq!(changed["deleted_local_secrets"], 0);

    // Disconnecting goes back to local secrets, of which there are none.
    let (status, _) = app.call("DELETE", &app.s("/secret-source"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app.call("DELETE", &app.s("/secret-source"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, list) = app.call("GET", &app.s("/secrets"), None).await;
    assert_eq!(list["source"], "local");
    assert_eq!(list["secrets"], json!([]));
    let (status, _) = app
        .call(
            "PUT",
            &app.s("/secrets/NEW_KEY"),
            Some(json!({"value": "x"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn agents_read_their_secrets_from_infisical() {
    let app = test_app().await;
    let infisical = infisical().await;
    let (status, _) = connect(&app, infisical.source()).await;
    assert_eq!(status, StatusCode::OK);

    // Built-in providers are connected by Infisical's secrets, and endpoint keys come from it.
    let (_, providers) = app.call("GET", &app.s("/providers"), None).await;
    assert_eq!(providers["secret_source"], "infisical");
    let anthropic = providers["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["id"] == "anthropic")
        .unwrap();
    assert_eq!(anthropic["connected"], true);
    let (status, endpoint) = app
        .call(
            "POST",
            &app.s("/custom-providers"),
            Some(json!({"name": "Box", "slug": "box", "base_url": "http://127.0.0.1:9/v1", "api_key_secret": "LOCAL_API_KEY"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{endpoint}");

    let (status, agent) = app
        .call(
            "POST",
            &app.s("/agents"),
            Some(json!({"name": "Scout", "model": "anthropic/claude-sonnet-5-5"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let agent_id = agent["id"].as_str().unwrap().to_owned();
    app.wait_for(&agent_id, is_state("running")).await;
    assert_eq!(read(&app, &agent_id, "secret"), "sk-from-infisical\n");
    assert_eq!(
        read(&app, &agent_id, "provider-env"),
        "TUTTOFARE_PROVIDER_KEY_BOX=sk-imported\n"
    );
    let logins = infisical.logins();

    // A new value reaches the agent when it restarts, with the token already held.
    infisical.set("ANTHROPIC_API_KEY", "sk-rotated");
    app.agents.restart(&agent_id).await;
    app.wait_for(&agent_id, is_state("running")).await;
    assert_eq!(read(&app, &agent_id, "secret"), "sk-rotated\n");
    assert_eq!(infisical.logins(), logins);

    // A token Infisical no longer takes means signing in again.
    infisical.revoke_tokens();
    app.agents.restart(&agent_id).await;
    app.wait_for(&agent_id, is_state("running")).await;
    assert_eq!(infisical.logins(), logins + 1);

    // Without Infisical the agent does not start, and says why; it starts once Infisical is back.
    infisical.set_down(true);
    app.agents.restart(&agent_id).await;
    let waiting = app.wait_for(&agent_id, is_state("backoff")).await;
    assert!(
        waiting["status"]["last_error"]
            .as_str()
            .unwrap()
            .contains("Could not read the space's secrets"),
        "{waiting}"
    );
    let (status, problem) = app.call("GET", &app.s("/secrets"), None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["code"], "secret_source_unavailable");
    let (status, providers) = app.call("GET", &app.s("/providers"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(providers["secret_source_error"].is_string(), "{providers}");
    infisical.set_down(false);
    app.wait_for(&agent_id, is_state("running")).await;
}

#[tokio::test]
async fn source_changes_restart_subagents_too() {
    let app = test_app().await;
    let infisical = infisical().await;
    let (status, _) = connect(&app, infisical.source()).await;
    assert_eq!(status, StatusCode::OK);
    let parent = app.create_agent_on("anthropic/claude-sonnet-5-5").await;
    app.wait_for(&parent, is_state("running")).await;
    // "slow" keeps the sub-agent busy, so it stays running.
    let spawned = tools::run(
        &app.agents,
        &parent,
        &json!({"tool": "spawn_subagent", "params": {"task": "t", "prompt": "slow"}}).to_string(),
    )
    .await;
    let child = spawned["result"]["id"].as_str().unwrap().to_owned();
    app.wait_for(&child, is_state("running")).await;
    assert_eq!(read(&app, &child, "secret"), "sk-from-infisical\n");

    infisical.set("ANTHROPIC_API_KEY", "sk-rotated");
    let (status, _) = connect(&app, infisical.source()).await;
    assert_eq!(status, StatusCode::OK);
    for agent in [&parent, &child] {
        app.wait_for(agent, is_state("running")).await;
        assert_eq!(read(&app, agent, "secret"), "sk-rotated\n", "{agent}");
    }
}

#[tokio::test]
async fn an_empty_key_makes_subagents_fall_back() {
    let app = test_app().await;
    let infisical = infisical().await;
    infisical.set("OPENAI_API_KEY", "sk-openai");
    let (status, _) = connect(&app, infisical.source()).await;
    assert_eq!(status, StatusCode::OK);
    let parent = app.create_agent_on("anthropic/claude-sonnet-5-5").await;
    app.wait_for(&parent, is_state("running")).await;
    let (status, saved) = app
        .call(
            "PATCH",
            &format!("/api/v1/agents/{parent}"),
            Some(json!({"subagent_model": "openai/gpt-5"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");

    // Cleared in Infisical: listed, but pi has no key to use.
    infisical.set("OPENAI_API_KEY", "");
    let (status, _) = connect(&app, infisical.source()).await;
    assert_eq!(status, StatusCode::OK);
    let spawned = tools::run(
        &app.agents,
        &parent,
        &json!({"tool": "spawn_subagent", "params": {"task": "t", "prompt": "go"}}).to_string(),
    )
    .await;
    assert_eq!(
        spawned["result"]["model"], "anthropic/claude-sonnet-5-5",
        "{spawned}"
    );
    assert!(spawned["result"]["warning"].is_string(), "{spawned}");
}

#[tokio::test]
async fn an_agent_whose_endpoint_key_is_missing_does_not_start() {
    let app = test_app().await;
    let infisical = infisical().await;
    let (status, _) = connect(&app, infisical.source()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app
        .call(
            "POST",
            &app.s("/custom-providers"),
            Some(json!({"name": "Box", "slug": "box", "base_url": "http://127.0.0.1:9/v1", "api_key_secret": "BOX_API_KEY"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let agent = app.create_agent_on("box/m").await;
    let waiting = app.wait_for(&agent, is_state("backoff")).await;
    assert!(
        waiting["status"]["last_error"]
            .as_str()
            .unwrap()
            .contains("no secret BOX_API_KEY"),
        "{waiting}"
    );
    infisical.set("BOX_API_KEY", "sk-box");
    app.wait_for(&agent, is_state("running")).await;
    assert_eq!(
        read(&app, &agent, "provider-env"),
        "TUTTOFARE_PROVIDER_KEY_BOX=sk-box\n"
    );
}

#[tokio::test]
async fn an_unreadable_credential_is_reported_not_fatal() {
    let app = test_app().await;
    let infisical = infisical().await;
    let (status, _) = connect(&app, infisical.source()).await;
    assert_eq!(status, StatusCode::OK);
    // As after restoring a backup with another server key.
    sqlx::query("UPDATE secret_sources SET credential_ciphertext = 'AAAA'")
        .execute(app.db.pool())
        .await
        .unwrap();
    let (status, providers) = app.call("GET", &app.s("/providers"), None).await;
    assert_eq!(status, StatusCode::OK, "{providers}");
    assert_eq!(providers["secret_source"], "infisical");
    assert!(
        providers["secret_source_error"]
            .as_str()
            .unwrap()
            .contains("Connect it again"),
        "{providers}"
    );
    let (status, problem) = app.call("GET", &app.s("/secrets"), None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["code"], "secret_source_broken");
}

#[tokio::test]
async fn transport_errors_never_quote_what_the_other_side_sent() {
    // An "Infisical" that redirects forever, reflecting a token into the redirect URL.
    let app_router = axum::Router::new().route(
        "/api/v1/auth/universal-auth/login",
        axum::routing::post(|| async {
            (
                StatusCode::TEMPORARY_REDIRECT,
                [(
                    axum::http::header::LOCATION,
                    "/api/v1/auth/universal-auth/login?reflected=private-token-123",
                )],
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app_router).await.unwrap() });

    let app = test_app().await;
    let infisical = FakeInfisical::start().await;
    let mut looping = infisical.source();
    looping["site_url"] = json!(format!("http://{address}"));
    let (status, problem) = connect(&app, looping).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let detail = problem["detail"].as_str().unwrap();
    assert!(detail.contains("redirected too often"), "{problem}");
    assert!(!detail.contains("private-token"), "{problem}");
}

#[tokio::test]
async fn validates_settings_before_calling_infisical() {
    let app = test_app().await;
    for (field, value) in [
        ("site_url", "ftp://infisical.example"),
        ("project_id", ""),
        ("environment", "has space"),
        ("client_id", ""),
        ("secret_path", "/a b"),
    ] {
        let mut body = json!({
            "kind": "infisical", "site_url": "https://app.infisical.com", "project_id": "p",
            "environment": "prod", "secret_path": "/", "client_id": "c", "client_secret": "s",
        });
        body[field] = json!(value);
        let (status, problem) = connect(&app, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}");
        assert_eq!(problem["code"], "invalid_secret_source", "{field}");
    }
}
