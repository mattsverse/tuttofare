//! Connectors (`src/connectors.rs`) against a fake MCP server that also plays its own OAuth
//! authorization server, with `tests/fixtures/fake-pi` standing in for pi.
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

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::{TestApp, is_state, test_app};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

#[derive(Default)]
struct Fake {
    base: String,
    /// The access token `/mcp` accepts.
    access_token: String,
    /// The PKCE challenge of the sign-in in progress.
    challenge: String,
    refreshes: u32,
    /// Headers of the last request to an MCP endpoint.
    last_headers: Vec<(String, String)>,
    /// How many times the connector catalog was fetched.
    catalog_fetches: u32,
}

type Shared = Arc<Mutex<Fake>>;

async fn start_fake() -> Shared {
    let fake: Shared = Arc::default();
    let app = Router::new()
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(resource_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(server_metadata),
        )
        .route("/register", post(register))
        .route("/token", post(token))
        .route("/mcp", post(mcp_oauth))
        .route("/keyed", post(mcp_keyed))
        .route("/catalog/index.json", get(catalog_index))
        .with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fake.lock().unwrap().base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    fake
}

async fn resource_metadata(State(fake): State<Shared>) -> Response {
    let base = fake.lock().unwrap().base.clone();
    axum::Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": ["tools"],
    }))
    .into_response()
}

async fn server_metadata(State(fake): State<Shared>) -> Response {
    let base = fake.lock().unwrap().base.clone();
    axum::Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "code_challenge_methods_supported": ["S256"],
    }))
    .into_response()
}

async fn register(axum::Json(body): axum::Json<Value>) -> Response {
    assert_eq!(
        body["redirect_uris"][0],
        "http://127.0.0.1:8888/api/v1/connectors/oauth/callback"
    );
    (
        StatusCode::CREATED,
        axum::Json(json!({"client_id": "client-1"})),
    )
        .into_response()
}

#[expect(
    clippy::significant_drop_tightening,
    reason = "the fake handles one token request at a time"
)]
async fn token(
    State(fake): State<Shared>,
    Form(form): Form<std::collections::HashMap<String, String>>,
) -> Response {
    let mut fake = fake.lock().unwrap();
    assert_eq!(form["client_id"], "client-1");
    assert_eq!(form["resource"], format!("{}/mcp", fake.base));
    match form["grant_type"].as_str() {
        "authorization_code" => {
            let verifier_hash =
                URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes()));
            if form["code"] != "code-1" || verifier_hash != fake.challenge {
                return (
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({"error": "invalid_grant"})),
                )
                    .into_response();
            }
            "at-1".clone_into(&mut fake.access_token);
            axum::Json(json!({"access_token": "at-1", "refresh_token": "rt-1", "expires_in": 3600, "token_type": "Bearer"}))
                .into_response()
        }
        "refresh_token" => {
            assert_eq!(form["refresh_token"], "rt-1");
            fake.refreshes += 1;
            "at-2".clone_into(&mut fake.access_token);
            // No new refresh token: the old one stays in use.
            axum::Json(json!({"access_token": "at-2", "expires_in": 3600, "token_type": "Bearer"}))
                .into_response()
        }
        other => panic!("unexpected grant {other}"),
    }
}

async fn mcp_oauth(State(fake): State<Shared>, headers: HeaderMap, body: String) -> Response {
    let (expected, base) = {
        let fake = fake.lock().unwrap();
        (format!("Bearer {}", fake.access_token), fake.base.clone())
    };
    let authorized = headers
        .get(header::AUTHORIZATION)
        .is_some_and(|value| value.to_str().unwrap() == expected);
    if !authorized {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header(
                header::WWW_AUTHENTICATE,
                format!(
                    r#"Bearer resource_metadata="{base}/.well-known/oauth-protected-resource/mcp""#
                ),
            )
            .body(Body::empty())
            .unwrap();
    }
    mcp(&fake, &headers, &body)
}

/// A connector catalog with one entry for `/keyed` and one invalid entry.
async fn catalog_index(State(fake): State<Shared>) -> Response {
    let base = {
        let mut fake = fake.lock().unwrap();
        fake.catalog_fetches += 1;
        fake.base.clone()
    };
    axum::Json(json!({
        "schema_version": 1,
        "connectors": [
            {
                "id": "keyed",
                "name": "Keyed Tools",
                "description": "Echoes things.",
                "version": 3,
                "url": format!("{base}/{{{{path}}}}"),
                "auth": { "kind": "headers", "headers": { "X-Api-Key": "{{api_key}}" } },
                "inputs": {
                    "type": "object",
                    "required": ["api_key"],
                    "properties": {
                        "api_key": { "type": "string", "title": "API key", "format": "password" },
                        "path": { "type": "string", "enum": ["keyed", "mcp"], "default": "keyed" }
                    }
                }
            },
            { "id": "broken", "name": "Broken", "description": "", "version": 1, "url": "nope", "auth": { "kind": "none" } }
        ]
    }))
    .into_response()
}

async fn mcp_keyed(State(fake): State<Shared>, headers: HeaderMap, body: String) -> Response {
    if headers.get("x-api-key").is_none_or(|key| key != "k1") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    mcp(&fake, &headers, &body)
}

/// A tiny MCP server: one tool, `echo`. Lists tools as server-sent events.
fn mcp(fake: &Shared, headers: &HeaderMap, body: &str) -> Response {
    fake.lock().unwrap().last_headers = headers
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    let message: Value = serde_json::from_str(body).unwrap();
    let id = message["id"].clone();
    match message["method"].as_str().unwrap() {
        "initialize" => Response::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .header("mcp-session-id", "session-1")
            .body(Body::from(
                json!({"jsonrpc": "2.0", "id": id, "result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "fake", "version": "1"},
                }})
                .to_string(),
            ))
            .unwrap(),
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        "tools/list" => {
            assert_eq!(headers["mcp-session-id"], "session-1");
            let answer = json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [
                {"name": "echo", "description": "Says it back.\nMore detail.", "inputSchema": {"type": "object"}},
            ]}});
            Response::builder()
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(format!(
                    "event: message\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}}\n\n\
                     event: message\ndata: {answer}\n\n"
                )))
                .unwrap()
        }
        other => panic!("unexpected method {other}"),
    }
}

fn base(fake: &Shared) -> String {
    fake.lock().unwrap().base.clone()
}

/// Sends a JSON-RPC message to the proxy the way pi would.
async fn via_proxy(
    app: &TestApp,
    connector_id: &str,
    token: &str,
    message: &Value,
) -> (StatusCode, HeaderMap, String) {
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/mcp/{connector_id}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("mcp-session-id", "session-1")
        .body(Body::from(message.to_string()))
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8(body.to_vec()).unwrap())
}

/// The agent's MCP token, once a launch with connectors wrote one.
async fn agent_token(app: &TestApp, agent_id: &str, not: &str) -> String {
    let path = app
        .dir
        .path()
        .join(format!("agents/{agent_id}/home/mcp-token"));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let token = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if !token.is_empty() && token != not {
            return token;
        }
        assert!(tokio::time::Instant::now() < deadline, "no MCP token");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Adds a connector to the fake's `/keyed` endpoint, which wants `X-Api-Key: k1`.
async fn add_keyed(app: &TestApp, fake: &Shared) -> String {
    let (status, connector) = app
        .call(
            "POST",
            &app.s("/connectors"),
            Some(json!({
                "name": "Keyed Tools",
                "url": format!("{}/keyed", base(fake)),
                "auth_kind": "headers",
                "headers": [{"name": "X-Api-Key", "value": "k1"}],
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{connector}");
    assert_eq!(connector["slug"], "keyed-tools");
    assert_eq!(connector["header_names"], json!(["X-Api-Key"]));
    assert_eq!(connector["ready"], true);
    assert!(!connector.to_string().contains("k1"), "values stay hidden");
    connector["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn header_connector_checks_its_credentials() {
    let fake = start_fake().await;
    let app = test_app().await;
    let id = add_keyed(&app, &fake).await;

    let (status, checked) = app
        .call("POST", &format!("/api/v1/connectors/{id}/check"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!(
        checked["tools"],
        json!([{"name": "echo", "description": "Says it back."}])
    );

    // A wrong key is reported on the connector.
    let (status, _) = app
        .call(
            "PATCH",
            &format!("/api/v1/connectors/{id}"),
            Some(json!({"headers": [{"name": "X-Api-Key", "value": "wrong"}]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, problem) = app
        .call("POST", &format!("/api/v1/connectors/{id}/check"), None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "connector_unauthorized");
    let (_, list) = app.call("GET", &app.s("/connectors"), None).await;
    assert!(
        list[0]["auth_error"]
            .as_str()
            .unwrap()
            .contains("refused the headers")
    );
}

#[tokio::test]
async fn agents_reach_connectors_through_the_proxy() {
    let fake = start_fake().await;
    let app = test_app().await;
    app.connectors
        .set_local_addr("127.0.0.1:8787".parse().unwrap());
    let id = add_keyed(&app, &fake).await;

    // Turn it on for an agent: its pi gets mcp.json and a token, never the key.
    let agent_id = app.create_agent().await;
    app.wait_for(&agent_id, is_state("running")).await;
    let (status, chosen) = app
        .call(
            "PUT",
            &format!("/api/v1/agents/{agent_id}/connectors"),
            Some(json!({"connector_ids": [id]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{chosen}");
    let token = agent_token(&app, &agent_id, "").await;
    let mcp_json: Value = serde_json::from_str(
        &std::fs::read_to_string(
            app.dir
                .path()
                .join(format!("agents/{agent_id}/home/.pi/agent/mcp.json")),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        mcp_json["mcpServers"]["keyed-tools"],
        json!({
            "url": format!("http://127.0.0.1:8787/api/v1/mcp/{id}"),
            "headers": {"Authorization": "Bearer ${TUTTOFARE_MCP_TOKEN}"},
            "exposure": "codemode",
            "description": "Keyed Tools",
        })
    );
    assert!(!mcp_json.to_string().contains("k1"));

    let list = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list", "params": {}});
    let (status, headers, body) = via_proxy(&app, &id, &token, &list).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers[header::CONTENT_TYPE], "text/event-stream");
    assert!(body.contains(r#""name":"echo""#), "{body}");
    let seen = fake.lock().unwrap().last_headers.clone();
    assert!(seen.contains(&("x-api-key".into(), "k1".into())));
    assert!(
        seen.iter().all(|(name, _)| name != "authorization"),
        "the agent's token stays here"
    );

    // Wrong token, or a connector the agent does not use.
    assert_eq!(
        via_proxy(&app, &id, "nope", &list).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (_, other) = app
        .call(
            "POST",
            &app.s("/connectors"),
            Some(json!({"name": "Other", "url": format!("{}/keyed", base(&fake)), "auth_kind": "none"})),
        )
        .await;
    let other_id = other["id"].as_str().unwrap();
    assert_eq!(
        via_proxy(&app, other_id, &token, &list).await.0,
        StatusCode::NOT_FOUND
    );

    // Stopping the agent ends its token.
    app.call("POST", &format!("/api/v1/agents/{agent_id}/stop"), None)
        .await;
    assert_eq!(
        via_proxy(&app, &id, &token, &list).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Deleting the connector takes it off the agent.
    let (status, _) = app
        .call("DELETE", &format!("/api/v1/connectors/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, chosen) = app
        .call(
            "GET",
            &format!("/api/v1/agents/{agent_id}/connectors"),
            None,
        )
        .await;
    assert_eq!(chosen["connector_ids"], json!([]));
}

#[tokio::test]
async fn oauth_connector_signs_in_and_refreshes() {
    let fake = start_fake().await;
    let app = test_app().await;
    let base = base(&fake);

    let (status, connector) = app
        .call(
            "POST",
            &app.s("/connectors"),
            Some(json!({"name": "Linear", "url": format!("{base}/mcp"), "auth_kind": "oauth"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{connector}");
    assert_eq!(connector["ready"], false);
    let id = connector["id"].as_str().unwrap().to_owned();
    let (status, problem) = app
        .call("POST", &format!("/api/v1/connectors/{id}/check"), None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "connector_sign_in_required");

    let (status, started) = app
        .call(
            "POST",
            &format!("/api/v1/connectors/{id}/oauth/start"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let url = reqwest::Url::parse(started["authorization_url"].as_str().unwrap()).unwrap();
    assert_eq!(
        url.as_str().split('?').next().unwrap(),
        format!("{base}/authorize")
    );
    let query: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
    assert_eq!(query["client_id"], "client-1");
    assert_eq!(query["response_type"], "code");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["resource"], format!("{base}/mcp"));
    assert_eq!(query["scope"], "tools");
    assert_eq!(
        query["redirect_uri"],
        "http://127.0.0.1:8888/api/v1/connectors/oauth/callback"
    );
    query["code_challenge"].clone_into(&mut fake.lock().unwrap().challenge);

    // A made-up state is refused.
    let location = callback(&app, "state=forged&code=code-1").await;
    assert!(location.contains("error="), "{location}");

    // The browser comes back with the code.
    let location = callback(&app, &format!("state={}&code=code-1", query["state"])).await;
    assert_eq!(
        location,
        format!("/s/{}/settings/connectors?connected={id}", app.space)
    );
    // A state works once.
    let location = callback(&app, &format!("state={}&code=code-1", query["state"])).await;
    assert!(location.contains("error="), "{location}");

    let (_, list) = app.call("GET", &app.s("/connectors"), None).await;
    assert_eq!(list[0]["ready"], true);
    assert!(list[0]["oauth_authorized_at"].is_i64());
    assert!(!list.to_string().contains("at-1"));

    let (status, checked) = app
        .call("POST", &format!("/api/v1/connectors/{id}/check"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{checked}");

    // The server stops accepting at-1: Tuttofare refreshes (getting at-2) and tries again.
    "revoked".clone_into(&mut fake.lock().unwrap().access_token);
    let (status, checked) = app
        .call("POST", &format!("/api/v1/connectors/{id}/check"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!(fake.lock().unwrap().refreshes, 1);
    let seen = fake.lock().unwrap().last_headers.clone();
    assert!(seen.contains(&("authorization".into(), "Bearer at-2".into())));

    // Signing out forgets the tokens.
    let (status, signed_out) = app
        .call(
            "POST",
            &format!("/api/v1/connectors/{id}/oauth/sign-out"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(signed_out["ready"], false);
}

/// Follows the authorization server's redirect back to Tuttofare; returns where Tuttofare sends
/// the browser next.
async fn callback(app: &TestApp, query: &str) -> String {
    let request = Request::builder()
        .uri(format!("/api/v1/connectors/oauth/callback?{query}"))
        .header(header::COOKIE, &app.cookie)
        .body(Body::empty())
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn installs_connectors_from_the_catalog() {
    let fake = start_fake().await;
    let app = test_app().await;
    let (status, catalog) = app.call("GET", "/api/v1/connector-catalog", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(catalog, json!([]), "no catalog until one is configured");

    app.connectors
        .set_catalog_url(&format!("{}/catalog/index.json", base(&fake)));
    let (status, catalog) = app.call("GET", "/api/v1/connector-catalog", None).await;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    assert_eq!(
        catalog.as_array().unwrap().len(),
        1,
        "the invalid entry is left out"
    );
    assert_eq!(catalog[0]["id"], "keyed");
    assert_eq!(catalog[0]["header_names"], json!(["X-Api-Key"]));
    assert_eq!(catalog[0]["inputs"][0]["name"], "api_key");
    assert_eq!(catalog[0]["inputs"][0]["format"], "password");
    assert_eq!(catalog[0]["inputs"][1]["options"], json!(["keyed", "mcp"]));

    let path = app.s("/connectors/install");
    let install = |body: Value| app.call("POST", &path, Some(body));
    let (status, problem) = install(json!({"catalog_id": "keyed", "inputs": {}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "missing_input");
    let (status, problem) = install(json!({"catalog_id": "nope"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "unknown_catalog_entry");

    let (status, connector) =
        install(json!({"catalog_id": "keyed", "inputs": {"api_key": "k1"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{connector}");
    assert_eq!(connector["slug"], "keyed");
    assert_eq!(connector["name"], "Keyed Tools");
    assert_eq!(connector["url"], format!("{}/keyed", base(&fake)));
    assert_eq!(connector["catalog_id"], "keyed");
    assert_eq!(connector["catalog_version"], 3);
    assert!(!connector.to_string().contains("k1"), "values stay hidden");

    let id = connector["id"].as_str().unwrap();
    let (status, checked) = app
        .call("POST", &format!("/api/v1/connectors/{id}/check"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!(checked["tools"][0]["name"], "echo");

    // The same entry again needs another id.
    let (status, _) = install(json!({"catalog_id": "keyed", "inputs": {"api_key": "k1"}})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) =
        install(json!({"catalog_id": "keyed", "slug": "keyed-2", "inputs": {"api_key": "k1"}}))
            .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        fake.lock().unwrap().catalog_fetches,
        1,
        "the catalog is cached"
    );
}

// --- Agents adding connectors ----------------------------------------------------------------

/// Starts an agent tool call that may wait for a person; await the handle for its answer.
fn start_tool(app: &TestApp, agent: &str, call: &Value) -> tokio::task::JoinHandle<Value> {
    let (agents, agent, call) = (app.agents.clone(), agent.to_owned(), call.to_string());
    tokio::spawn(async move { tuttofare_server::agents::tools::run(&agents, &agent, &call).await })
}

async fn run_tool(app: &TestApp, agent: &str, call: &Value) -> Value {
    tuttofare_server::agents::tools::run(&app.agents, agent, &call.to_string()).await
}

/// Waits for one of Tuttofare's own questions in `agent`'s conversation, other than `not`.
async fn own_question(app: &TestApp, agent: &str, not: &str) -> Value {
    let own = |request: &Value| {
        let id = request["id"].as_str().unwrap();
        id.starts_with("tuttofare-") && id != not
    };
    let status = app
        .wait_for(agent, |status| {
            status["pending_input"]
                .as_array()
                .is_some_and(|requests| requests.iter().any(own))
        })
        .await;
    status["status"]["pending_input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| own(request))
        .unwrap()
        .clone()
}

async fn answer_as(
    app: &TestApp,
    cookie: &str,
    agent: &str,
    question: &Value,
    body: Value,
) -> (StatusCode, Value) {
    let path = format!(
        "/api/v1/agents/{agent}/input/{}",
        question["id"].as_str().unwrap()
    );
    app.call_as(cookie, "POST", &path, Some(body)).await
}

/// A member (not an owner) of the test app's space; returns their session cookie.
async fn member(app: &TestApp) -> String {
    let (status, invite) = app
        .call("POST", &app.s("/invites"), Some(json!({"role": "member"})))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{invite}");
    app.sign_up(invite["url"].as_str().unwrap(), "m@example.com")
        .await
}

async fn wait_for_commands(app: &TestApp, agent: &str, count: usize) -> Vec<String> {
    let path = app.dir.path().join(format!("agents/{agent}/home/commands"));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let commands: Vec<String> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        if commands.len() >= count {
            return commands;
        }
        assert!(tokio::time::Instant::now() < deadline, "only {commands:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn mcp_json(app: &TestApp, agent: &str) -> Value {
    let path = app
        .dir
        .path()
        .join(format!("agents/{agent}/home/.pi/agent/mcp.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The result of the agent's `search_connectors`.
async fn search(app: &TestApp, agent: &str, query: &str) -> Value {
    let call = json!({"tool": "search_connectors", "params": {"query": query}});
    let found = run_tool(app, agent, &call).await;
    assert_eq!(found["ok"], true, "{found}");
    found["result"].clone()
}

/// Why the agent's `add_connector` with `params` is refused without asking anyone.
async fn add_refused(app: &TestApp, agent: &str, params: Value) -> String {
    let answer = run_tool(
        app,
        agent,
        &json!({"tool": "add_connector", "params": params}),
    )
    .await;
    assert_eq!(answer["ok"], false, "{answer}");
    answer["error"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn agents_add_catalog_connectors_once_an_owner_approves() {
    let fake = start_fake().await;
    let app = test_app().await;
    app.connectors
        .set_catalog_url(&format!("{}/catalog/index.json", base(&fake)));
    app.connectors
        .set_local_addr("127.0.0.1:8787".parse().unwrap());
    let agent = app.create_agent().await;
    app.wait_for(&agent, is_state("running")).await;
    // Started without connectors, it still has a token for those it adds later.
    let token = agent_token(&app, &agent, "").await;

    let found = search(&app, &agent, "keyed").await;
    assert_eq!(found["space"], json!([]));
    let entry = &found["catalog"][0];
    assert_eq!(entry["catalog_id"], "keyed");
    assert_eq!(entry["inputs"][0]["name"], "api_key");
    assert_eq!(entry["inputs"][0]["secret"], true);
    assert!(search(&app, &agent, "calendar").await["note"].is_string());

    // Agents never pass secrets.
    let secret = json!({"catalog_id": "keyed", "inputs": {"api_key": "k1"}});
    assert!(add_refused(&app, &agent, secret).await.contains("secret"));

    let call = start_tool(
        &app,
        &agent,
        &json!({"tool": "add_connector", "params": {"catalog_id": "keyed", "name": "Keys", "inputs": {"path": "keyed"}}}),
    );
    let question = own_question(&app, &agent, "").await;
    assert!(
        question["title"].as_str().unwrap().contains("Keys"),
        "{question}"
    );
    assert_eq!(question["owners_only"], true);
    assert_eq!(question["options"], json!(["Approve", "Deny"]));
    assert_eq!(question["fields"][0]["name"], "api_key");
    assert_eq!(question["fields"][0]["secret"], true);
    assert_eq!(question["fields"][0]["value"], Value::Null);
    assert_eq!(question["fields"][1]["value"], "keyed");

    // Members may not approve it, and fields the question lacks are refused.
    let bob = member(&app).await;
    let (status, problem) = answer_as(
        &app,
        &bob,
        &agent,
        &question,
        json!({"value": "Approve", "fields": {"api_key": "k1"}}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    assert_eq!(problem["code"], "owners_only");
    let (status, _) = answer_as(
        &app,
        &app.cookie,
        &agent,
        &question,
        json!({"value": "Approve", "fields": {"nope": "x"}}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, problem) = answer_as(
        &app,
        &app.cookie,
        &agent,
        &question,
        json!({"value": "Approve", "fields": {"api_key": "k1", "path": "keyed"}}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{problem}");
    let added = call.await.unwrap();
    assert_eq!(added["ok"], true, "{added}");
    assert_eq!(added["result"]["id"], "keyed");
    assert_eq!(added["result"]["ready"], true);
    assert!(!added.to_string().contains("k1"), "the agent never sees it");

    let (_, list) = app.call("GET", &app.s("/connectors"), None).await;
    assert_eq!(list[0]["catalog_id"], "keyed");
    assert_eq!(list[0]["name"], "Keys", "the name the owner approved");
    let id = list[0]["id"].as_str().unwrap().to_owned();
    let (_, used) = app
        .call("GET", &format!("/api/v1/agents/{agent}/connectors"), None)
        .await;
    assert_eq!(used["connector_ids"], json!([id]));

    // It reloads rather than restarting, and its token reaches the new connector.
    assert_eq!(
        wait_for_commands(&app, &agent, 1).await,
        ["/tuttofare-reload"]
    );
    assert!(mcp_json(&app, &agent)["mcpServers"]["keyed"]["url"].is_string());
    let (_, status) = app
        .call("GET", &format!("/api/v1/agents/{agent}"), None)
        .await;
    assert_eq!(status["status"]["restarts"], 0);
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
    let (status, _, _) = via_proxy(&app, &id, &token, &initialize).await;
    assert_eq!(status, StatusCode::OK);

    let found = search(&app, &agent, "").await;
    assert_eq!(found["space"][0]["enabled_for_you"], true);
    assert_eq!(found["catalog"][0]["installed_as"], json!(["keyed"]));
    let again = add_refused(&app, &agent, json!({"catalog_id": "keyed"})).await;
    assert!(again.contains("use_connector"), "{again}");
}

#[tokio::test]
async fn agents_add_servers_by_hand_with_the_person_entering_headers() {
    let fake = start_fake().await;
    let app = test_app().await;
    let agent = app.create_agent().await;
    app.wait_for(&agent, is_state("running")).await;
    let params = json!({
        "name": "Keyed Tools",
        "url": format!("{}/keyed", base(&fake)),
        "auth_kind": "headers",
        "header_names": ["X-Api-Key"],
    });
    let call = json!({"tool": "add_connector", "params": params});

    // Denied: nothing is added.
    let pending = start_tool(&app, &agent, &call);
    let question = own_question(&app, &agent, "").await;
    assert_eq!(question["fields"][0]["name"], "X-Api-Key");
    assert_eq!(question["fields"][0]["secret"], true);
    answer_as(
        &app,
        &app.cookie,
        &agent,
        &question,
        json!({"value": "Deny"}),
    )
    .await;
    let denied = pending.await.unwrap();
    assert_eq!(denied["ok"], false, "{denied}");
    let (_, list) = app.call("GET", &app.s("/connectors"), None).await;
    assert_eq!(list, json!([]));

    let pending = start_tool(&app, &agent, &call);
    let second = own_question(&app, &agent, question["id"].as_str().unwrap()).await;
    let (status, problem) = answer_as(
        &app,
        &app.cookie,
        &agent,
        &second,
        json!({"value": "Approve", "fields": {"X-Api-Key": "k1"}}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{problem}");
    let added = pending.await.unwrap();
    assert_eq!(added["ok"], true, "{added}");
    assert_eq!(added["result"]["id"], "keyed-tools");
    let (_, list) = app.call("GET", &app.s("/connectors"), None).await;
    let id = list[0]["id"].as_str().unwrap();
    let (status, checked) = app
        .call("POST", &format!("/api/v1/connectors/{id}/check"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{checked}");
}

#[tokio::test]
async fn agents_wait_for_an_owner_to_sign_in() {
    let fake = start_fake().await;
    let app = test_app().await;
    let base = base(&fake);
    let (status, connector) = app
        .call(
            "POST",
            &app.s("/connectors"),
            Some(json!({"name": "Linear", "url": format!("{base}/mcp"), "auth_kind": "oauth"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{connector}");
    let id = connector["id"].as_str().unwrap().to_owned();
    let agent = app.create_agent().await;
    app.wait_for(&agent, is_state("running")).await;

    let call = start_tool(
        &app,
        &agent,
        &json!({"tool": "use_connector", "params": {"id": "linear"}}),
    );
    let approval = own_question(&app, &agent, "").await;
    assert_eq!(approval["owners_only"], false, "members turn connectors on");
    let bob = member(&app).await;
    let (status, problem) =
        answer_as(&app, &bob, &agent, &approval, json!({"value": "Approve"})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{problem}");

    let sign_in = own_question(&app, &agent, approval["id"].as_str().unwrap()).await;
    assert_eq!(sign_in["sign_in_connector_id"], id.as_str());
    assert_eq!(sign_in["owners_only"], true);
    // Only Tuttofare answers "Signed in".
    let (status, _) = answer_as(
        &app,
        &app.cookie,
        &agent,
        &sign_in,
        json!({"value": "Signed in"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    sign_in_as_owner(&app, &fake, &id).await;

    let used = call.await.unwrap();
    assert_eq!(used["ok"], true, "{used}");
    assert_eq!(used["result"]["ready"], true);
    assert_eq!(used["result"]["outcome"], "enabled");
    let (_, status) = app
        .call("GET", &format!("/api/v1/agents/{agent}"), None)
        .await;
    assert_eq!(status["status"]["restarts"], 0, "a sign-in reloads, too");
}

/// Signs in to the OAuth connector `id` as the owner, as the browser would.
async fn sign_in_as_owner(app: &TestApp, fake: &Shared, id: &str) {
    let (_, started) = app
        .call(
            "POST",
            &format!("/api/v1/connectors/{id}/oauth/start"),
            None,
        )
        .await;
    let url = reqwest::Url::parse(started["authorization_url"].as_str().unwrap()).unwrap();
    let query: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
    query["code_challenge"].clone_into(&mut fake.lock().unwrap().challenge);
    let location = callback(app, &format!("state={}&code=code-1", query["state"])).await;
    assert!(location.contains("connected="), "{location}");
}

#[tokio::test]
async fn a_sign_in_while_approval_waits_counts() {
    let fake = start_fake().await;
    let app = test_app().await;
    let (_, connector) = app
        .call(
            "POST",
            &app.s("/connectors"),
            Some(json!({"name": "Linear", "url": format!("{}/mcp", base(&fake)), "auth_kind": "oauth"})),
        )
        .await;
    let id = connector["id"].as_str().unwrap().to_owned();
    let agent = app.create_agent().await;
    app.wait_for(&agent, is_state("running")).await;

    let call = start_tool(
        &app,
        &agent,
        &json!({"tool": "use_connector", "params": {"id": "linear"}}),
    );
    let approval = own_question(&app, &agent, "").await;
    // Someone signs in from Settings before approving: no sign-in question follows.
    sign_in_as_owner(&app, &fake, &id).await;
    let (status, _) = answer_as(
        &app,
        &app.cookie,
        &agent,
        &approval,
        json!({"value": "Approve"}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let used = call.await.unwrap();
    assert_eq!(used["ok"], true, "{used}");
    assert_eq!(used["result"]["ready"], true);
}
