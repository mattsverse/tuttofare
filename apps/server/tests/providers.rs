//! Built-in providers, OpenAI-compatible endpoints, and how agents get them.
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

use axum::Json;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use common::{TestApp, is_state, test_app};
use serde_json::{Value, json};

fn provider<'a>(list: &'a Value, id: &str) -> &'a Value {
    list["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap_or_else(|| panic!("no provider {id} in {list}"))
}

/// An OpenAI-compatible `/v1/models` that wants `Bearer sk-local`. Returns its base URL.
async fn models_endpoint() -> String {
    let app = axum::Router::new().route(
        "/v1/models",
        get(|headers: HeaderMap| async move {
            if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer sk-local")
            {
                return (StatusCode::UNAUTHORIZED, Json(json!({"error": "no"})));
            }
            (
                StatusCode::OK,
                Json(json!({"object": "list", "data": [{"id": "qwen3"}, {"id": "llama4"}]})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}/v1")
}

async fn read_when(app: &TestApp, path: std::path::PathBuf, contains: &str) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if text.contains(contains) {
            return text;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{} never contained {contains}: {text}",
            path.display()
        );
        let _ = app;
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn lists_builtin_providers_with_pi_models() {
    let app = test_app().await;
    let (status, list) = app.call("GET", &app.s("/providers"), None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(list["catalog_error"].is_null(), "{list}");

    let anthropic = provider(&list, "anthropic");
    assert_eq!(anthropic["kind"], "builtin");
    assert_eq!(anthropic["env_var"], "ANTHROPIC_API_KEY");
    assert_eq!(anthropic["connected"], false);
    assert_eq!(anthropic["models"][0]["id"], "claude-sonnet-5-5");
    assert_eq!(anthropic["models"][0]["context_window"], 1_000_000);
    // One key serving two pi providers shows both, named apart.
    let go = provider(&list, "opencode-go");
    assert_eq!(go["name"], "OpenCode Zen and Go (opencode-go)");
    assert_eq!(go["models"][0]["id"], "glm-5");
    assert_eq!(provider(&list, "opencode")["models"], json!([]));

    app.call(
        "PUT",
        &app.s("/secrets/OPENCODE_API_KEY"),
        Some(json!({"value": "k"})),
    )
    .await;
    let (_, list) = app.call("GET", &app.s("/providers"), None).await;
    assert_eq!(provider(&list, "opencode")["connected"], true);
    assert_eq!(provider(&list, "opencode-go")["connected"], true);
    assert_eq!(provider(&list, "anthropic")["connected"], false);
}

#[tokio::test]
async fn builtin_base_urls_reach_agents() {
    let app = test_app().await;
    let url = app.s("/providers/anthropic");
    for (body, code) in [
        (
            json!({"base_url": "ftp://gateway.example.com"}),
            "invalid_base_url",
        ),
        (
            json!({"base_url": "gateway.example.com"}),
            "invalid_base_url",
        ),
    ] {
        let (status, problem) = app.call("PUT", &url, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
        assert_eq!(problem["code"], code);
    }
    let (status, _) = app
        .call(
            "PUT",
            &app.s("/providers/ollama"),
            Some(json!({"base_url": "http://x"})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    app.put_secret("ANTHROPIC_API_KEY", "sk-ant").await;
    let (status, agent) = app
        .call(
            "POST",
            &app.s("/agents"),
            Some(json!({"name": "Proxied", "model": "anthropic/claude-sonnet-5-5"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let agent_id = agent["id"].as_str().unwrap().to_owned();
    app.wait_for(&agent_id, is_state("running")).await;
    let models_file = app
        .dir
        .path()
        .join("agents")
        .join(&agent_id)
        .join("home/.pi/agent/models.json");
    assert!(!models_file.exists());

    // Setting it restarts the agent with the override, and only the URL: pi keeps the rest.
    let (status, saved) = app
        .call(
            "PUT",
            &url,
            Some(json!({"base_url": "https://gateway.example.com/"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        saved,
        json!({"provider": "anthropic", "base_url": "https://gateway.example.com"})
    );
    let text = read_when(&app, models_file.clone(), "gateway.example.com").await;
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"providers": {"anthropic": {"baseUrl": "https://gateway.example.com"}}})
    );
    let (_, list) = app.call("GET", &app.s("/providers"), None).await;
    assert_eq!(
        provider(&list, "anthropic")["base_url"],
        "https://gateway.example.com"
    );
    assert!(provider(&list, "openai")["base_url"].is_null());

    // Disconnecting the provider forgets it too.
    let (status, _) = app
        .call("DELETE", &app.s("/secrets/ANTHROPIC_API_KEY"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, list) = app.call("GET", &app.s("/providers"), None).await;
    assert!(provider(&list, "anthropic")["base_url"].is_null(), "{list}");
    app.put_secret("ANTHROPIC_API_KEY", "sk-ant").await;
    app.call(
        "PUT",
        &url,
        Some(json!({"base_url": "https://gateway.example.com"})),
    )
    .await;

    // Clearing it goes back to pi's own API.
    let (status, saved) = app.call("PUT", &url, Some(json!({"base_url": null}))).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert!(saved["base_url"].is_null());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while models_file.exists() {
        assert!(tokio::time::Instant::now() < deadline, "models.json stayed");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn custom_endpoints_reach_agents() {
    let app = test_app().await;
    let base_url = models_endpoint().await;

    let (status, problem) = app
        .call(
            "POST",
            &app.s("/custom-providers"),
            Some(json!({"name": "Mine", "slug": "anthropic", "base_url": base_url})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "reserved_provider_id");

    // The key is one of the space's secrets, named on the endpoint.
    app.put_secret("LOCAL_API_KEY", "sk-local").await;
    let (status, created) = app
        .call(
            "POST",
            &app.s("/custom-providers"),
            Some(json!({"name": "Local box", "slug": "local", "base_url": format!("{base_url}/"), "api_key_secret": "LOCAL_API_KEY", "models": ["qwen3"]})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["base_url"], base_url);
    assert_eq!(created["api_key_secret"], "LOCAL_API_KEY");
    let provider_id = created["id"].as_str().unwrap().to_owned();

    let (status, problem) = app
        .call(
            "POST",
            &app.s("/custom-providers"),
            Some(json!({"name": "Again", "slug": "local", "base_url": base_url})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "provider_id_taken");

    let (_, list) = app.call("GET", &app.s("/providers"), None).await;
    let local = provider(&list, "local");
    assert_eq!(local["kind"], "custom");
    assert_eq!(local["connected"], true);
    assert_eq!(local["models"][0]["id"], "qwen3");

    // An agent on a model the endpoint was not told about still gets it.
    let (status, agent) = app
        .call(
            "POST",
            &app.s("/agents"),
            Some(json!({"name": "Local", "model": "local/llama4"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let agent_id = agent["id"].as_str().unwrap().to_owned();
    app.wait_for(&agent_id, is_state("running")).await;

    let home = app.dir.path().join("agents").join(&agent_id).join("home");
    let models: Value =
        serde_json::from_str(&std::fs::read_to_string(home.join(".pi/agent/models.json")).unwrap())
            .unwrap();
    assert_eq!(
        models,
        json!({"providers": {"local": {
            "name": "Local box",
            "baseUrl": base_url,
            "api": "openai-completions",
            "apiKey": "$TUTTOFARE_PROVIDER_KEY_LOCAL",
            "models": [{"id": "qwen3", "name": "qwen3"}, {"id": "llama4", "name": "llama4"}],
        }}})
    );
    assert_eq!(
        std::fs::read_to_string(home.join("provider-env")).unwrap(),
        "TUTTOFARE_PROVIDER_KEY_LOCAL=sk-local\n"
    );

    // In use: cannot be deleted. Changing it restarts the agent with the new list.
    let (status, problem) = app
        .call(
            "DELETE",
            &format!("/api/v1/custom-providers/{provider_id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "provider_in_use");
    let (status, _) = app
        .call(
            "PATCH",
            &format!("/api/v1/custom-providers/{provider_id}"),
            Some(json!({"models": ["qwen3", "mistral-small"], "api_key_secret": ""})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    read_when(&app, home.join(".pi/agent/models.json"), "mistral-small").await;
    read_when(
        &app,
        home.join("provider-env"),
        "TUTTOFARE_PROVIDER_KEY_LOCAL=not-needed",
    )
    .await;

    app.call("DELETE", &format!("/api/v1/agents/{agent_id}"), None)
        .await;
    let (status, _) = app
        .call(
            "DELETE",
            &format!("/api/v1/custom-providers/{provider_id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn endpoint_keys_are_named_secrets() {
    let app = test_app().await;
    for name in ["PATH", "lower", "BOAT_API_KEY"] {
        let (status, problem) = app
            .call(
                "POST",
                &app.s("/custom-providers"),
                Some(json!({"name": "Box", "slug": "box", "base_url": "http://x/v1", "api_key_secret": name})),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}");
        assert!(
            problem["code"].as_str().unwrap().ends_with("secret_name")
                || problem["code"] == "managed_secret",
            "{problem}"
        );
    }
    let (status, created) = app
        .call(
            "POST",
            &app.s("/custom-providers"),
            Some(json!({"name": "Box", "slug": "box", "base_url": "http://x/v1", "api_key_secret": " "})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(created["api_key_secret"].is_null());
}

#[tokio::test]
async fn probes_openai_compatible_endpoints() {
    let app = test_app().await;
    let base_url = models_endpoint().await;

    let (status, probed) = app
        .call(
            "POST",
            &app.s("/custom-providers/probe"),
            Some(json!({"base_url": base_url, "api_key": "sk-local"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{probed}");
    assert_eq!(probed["models"], json!(["llama4", "qwen3"]));

    let (status, problem) = app
        .call(
            "POST",
            &app.s("/custom-providers/probe"),
            Some(json!({"base_url": base_url})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "probe_failed");
    assert!(
        problem["detail"].as_str().unwrap().contains("401"),
        "{problem}"
    );

    // A secret's value, before the endpoint is saved.
    let (status, problem) = app
        .call(
            "POST",
            &app.s("/custom-providers/probe"),
            Some(json!({"base_url": base_url, "api_key_secret": "LOCAL_API_KEY"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "missing_key_secret");
    app.put_secret("LOCAL_API_KEY", "sk-local").await;
    let (status, probed) = app
        .call(
            "POST",
            &app.s("/custom-providers/probe"),
            Some(json!({"base_url": base_url, "api_key_secret": "LOCAL_API_KEY"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{probed}");

    // A saved endpoint probes with its secret.
    let (_, created) = app
        .call(
            "POST",
            &app.s("/custom-providers"),
            Some(json!({"name": "Local", "slug": "local", "base_url": base_url, "api_key_secret": "LOCAL_API_KEY"})),
        )
        .await;
    let (status, probed) = app
        .call(
            "POST",
            &app.s("/custom-providers/probe"),
            Some(json!({"custom_provider_id": created["id"]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{probed}");
    assert_eq!(probed["models"], json!(["llama4", "qwen3"]));
}

#[tokio::test]
async fn hides_other_spaces_endpoints() {
    let app = test_app().await;
    sqlx::query(
        "INSERT INTO spaces (id, name, created_at, updated_at) VALUES ('other', 'B', 0, 0)",
    )
    .execute(app.db.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO custom_providers (id, space_id, slug, name, base_url, models, created_at, updated_at) \
         VALUES ('theirs', 'other', 'their-box', 'Theirs', 'http://x/v1', '[]', 0, 0)",
    )
    .execute(app.db.pool())
    .await
    .unwrap();

    let (_, list) = app.call("GET", &app.s("/custom-providers"), None).await;
    assert_eq!(list, json!([]));
    let (status, _) = app
        .call(
            "PATCH",
            "/api/v1/custom-providers/theirs",
            Some(json!({"name": "Mine"})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = app
        .call(
            "POST",
            &app.s("/custom-providers/probe"),
            Some(json!({"custom_provider_id": "theirs"})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Their endpoint is not a provider for this user's agents.
    let (status, problem) = app
        .call(
            "POST",
            &app.s("/agents"),
            Some(json!({"name": "X", "model": "their-box/m"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "unknown_provider");
}
