//! Runs against a fresh SQLite database in a temp dir.
#![allow(
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    reason = "integration tests: clippy.toml's in-test exemptions only reach `#[cfg(test)]` code"
)]

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use tuttofare_server::agents::Supervisor;
use tuttofare_server::app::{self, AppState};
use tuttofare_server::auth::setup::SetupGate;
use tuttofare_server::channels::Channels;
use tuttofare_server::computers::{Computers, Providers};
use tuttofare_server::config::{ChannelArgs, ComputerArgs, Config, RuntimeArgs};
use tuttofare_server::connectors::Connectors;
use tuttofare_server::db::Db;
use tuttofare_server::runtime::Runtime;
use tuttofare_server::secrets::{Cipher, Secrets};
use tuttofare_server::triggers::Scheduler;

const ORIGIN: &str = "http://127.0.0.1:8888";
const SETUP_TOKEN: &str = "setup-token";

struct TestApp {
    router: Router,
    _dir: tempfile::TempDir,
}

async fn test_app() -> TestApp {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("test.db").display());
    let db = Db::connect(&url).await.unwrap();
    db.migrate().await.unwrap();
    let computers = Computers::new(
        db.clone(),
        Cipher::random(),
        Providers::new(&ComputerArgs {
            docker_bin: "docker".into(),
            docker_image: "ubuntu:24.04".into(),
            boat_api_url: "http://127.0.0.1:9/api/v1".into(),
            boat_client_id: None,
            boat_client_secret: None,
            boat_oauth_issuer: "http://127.0.0.1:9".into(),
        }),
    );
    let connectors = Connectors::new(db.clone(), Cipher::random(), ORIGIN).unwrap();
    let secrets = Secrets::new(db.clone(), Cipher::random()).unwrap();
    let agents = Supervisor::new(
        db.clone(),
        Runtime::new(RuntimeArgs {
            runtime_dir: dir.path().join("runtimes"),
            pi_bin: None,
        }),
        secrets.clone(),
        Scheduler::new(),
        computers.clone(),
        connectors.clone(),
        &dir.path().join("agents"),
    )
    .unwrap();
    let channels = Channels::new(
        db.clone(),
        Cipher::random(),
        agents.clone(),
        ORIGIN,
        ChannelArgs {
            telegram_api_url: "http://127.0.0.1:9".into(),
            discord_api_url: "http://127.0.0.1:9".into(),
            slack_api_url: "http://127.0.0.1:9".into(),
        },
    )
    .unwrap();
    let state = AppState {
        db: db.clone(),
        config: Config::new(ORIGIN),
        setup: SetupGate::with_token(SETUP_TOKEN.into()),
        cipher: Cipher::random(),
        secrets,
        agents,
        scheduler: Scheduler::new(),
        computers,
        connectors,
        channels,
    };
    TestApp {
        router: app::router(state),
        _dir: dir,
    }
}

struct Reply {
    status: StatusCode,
    cookie: Option<String>,
    body: Value,
}

async fn send(
    app: &TestApp,
    method: &str,
    path: &str,
    body: Option<Value>,
    auth: &[(&str, &str)],
) -> Reply {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in auth {
        request = request.header(*name, *value);
    }
    let request = match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => request.body(Body::empty()),
    }
    .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let cookie = response.headers().get(header::SET_COOKIE).map(|value| {
        value
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    });
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Reply {
        status,
        cookie,
        body,
    }
}

async fn set_up_admin(app: &TestApp) -> String {
    let reply = send(
        app,
        "POST",
        "/api/v1/auth/setup",
        Some(json!({"token": SETUP_TOKEN, "email": "Admin@Example.com", "name": "Admin", "password": "correct horse battery"})),
        &[],
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    reply.cookie.expect("setup sets a session cookie")
}

#[tokio::test]
async fn setup_creates_one_admin_then_closes() {
    let app = test_app().await;
    let status = send(&app, "GET", "/api/v1/auth/setup", None, &[]).await;
    assert_eq!(status.body["required"], true);

    let wrong = send(
        &app,
        "POST",
        "/api/v1/auth/setup",
        Some(json!({"token": "nope", "email": "a@b.co", "name": "A", "password": "long enough password"})),
        &[],
    )
    .await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);

    let cookie = set_up_admin(&app).await;
    let me = send(&app, "GET", "/api/v1/auth/me", None, &[("cookie", &cookie)]).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["email"], "admin@example.com");
    assert_eq!(me.body["role"], "admin");

    let again = send(
        &app,
        "POST",
        "/api/v1/auth/setup",
        Some(json!({"token": SETUP_TOKEN, "email": "x@y.co", "name": "X", "password": "long enough password"})),
        &[],
    )
    .await;
    assert_eq!(again.status, StatusCode::FORBIDDEN);
    let status = send(&app, "GET", "/api/v1/auth/setup", None, &[]).await;
    assert_eq!(status.body["required"], false);
}

#[tokio::test]
async fn login_with_bearer_token_and_logout() {
    let app = test_app().await;
    set_up_admin(&app).await;

    let wrong = send(
        &app,
        "POST",
        "/api/v1/auth/login",
        Some(json!({"email": "admin@example.com", "password": "wrong password!"})),
        &[],
    )
    .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.body["code"], "authentication_required");

    let login = send(
        &app,
        "POST",
        "/api/v1/auth/login",
        Some(json!({"email": "admin@example.com", "password": "correct horse battery", "delivery": "token"})),
        &[],
    )
    .await;
    assert_eq!(login.status, StatusCode::OK);
    assert!(login.cookie.is_none());
    let bearer = format!("Bearer {}", login.body["token"].as_str().unwrap());

    let sessions = send(
        &app,
        "GET",
        "/api/v1/auth/sessions",
        None,
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(sessions.body.as_array().unwrap().len(), 2);

    let logout = send(
        &app,
        "POST",
        "/api/v1/auth/logout",
        None,
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(logout.status, StatusCode::NO_CONTENT);
    let me = send(
        &app,
        "GET",
        "/api/v1/auth/me",
        None,
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn rejects_cross_origin_writes() {
    let app = test_app().await;
    let cookie = set_up_admin(&app).await;
    let reply = send(
        &app,
        "POST",
        "/api/v1/auth/logout",
        None,
        &[("cookie", &cookie), ("origin", "https://evil.example")],
    )
    .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.body["code"], "foreign_origin");
    assert!(
        reply.body["detail"]
            .as_str()
            .unwrap()
            .contains("http://127.0.0.1:8888"),
        "{}",
        reply.body
    );
    let same = send(
        &app,
        "POST",
        "/api/v1/auth/logout",
        None,
        &[("cookie", &cookie), ("origin", ORIGIN)],
    )
    .await;
    assert_eq!(same.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn unknown_api_path_is_not_the_spa() {
    let app = test_app().await;
    let reply = send(&app, "GET", "/api/v1/nope", None, &[]).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn health_checks_the_database() {
    let app = test_app().await;
    let reply = send(&app, "GET", "/api/v1/health", None, &[]).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["status"], "ok");
}
