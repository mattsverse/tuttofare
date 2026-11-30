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
use tuttofare_server::auth::Passkeys;
use tuttofare_server::auth::setup::SetupGate;
use tuttofare_server::channels::Channels;
use tuttofare_server::computers::{Computers, Providers};
use tuttofare_server::config::{ChannelArgs, ComputerArgs, Config, RuntimeArgs};
use tuttofare_server::connectors::Connectors;
use tuttofare_server::db::Db;
use tuttofare_server::runtime::Runtime;
use tuttofare_server::secrets::{Cipher, Secrets};
use tuttofare_server::triggers::Scheduler;

#[path = "auth/soft_passkey.rs"]
mod soft_passkey;

use soft_passkey::SoftPasskey;

const ORIGIN: &str = "http://127.0.0.1:8888";
/// Passkeys need a domain: browsers refuse them on IP addresses.
const PASSKEY_ORIGIN: &str = "http://localhost:8888";
const SETUP_TOKEN: &str = "setup-token";

struct TestApp {
    router: Router,
    _dir: tempfile::TempDir,
}

async fn test_app() -> TestApp {
    test_app_at(ORIGIN).await
}

async fn test_app_at(origin: &str) -> TestApp {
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
    let connectors = Connectors::new(db.clone(), Cipher::random(), origin).unwrap();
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
        origin,
        ChannelArgs {
            telegram_api_url: "http://127.0.0.1:9".into(),
            discord_api_url: "http://127.0.0.1:9".into(),
            slack_api_url: "http://127.0.0.1:9".into(),
        },
    )
    .unwrap();
    let state = AppState {
        db: db.clone(),
        config: Config::new(origin),
        passkeys: Passkeys::new(origin),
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

/// Adds `passkey` to the account signed in with `cookie`. Returns the reply to finishing.
async fn register(app: &TestApp, cookie: &str, passkey: &mut SoftPasskey, name: &str) -> Reply {
    let start = send(
        app,
        "POST",
        "/api/v1/auth/passkeys/registration",
        None,
        &[("cookie", cookie)],
    )
    .await;
    assert_eq!(start.status, StatusCode::OK, "{:?}", start.body);
    let selection = &start.body["options"]["publicKey"]["authenticatorSelection"];
    assert_eq!(
        selection["residentKey"], "required",
        "sign-in needs discoverable passkeys"
    );
    let credential = passkey.create(&start.body["options"]);
    send(
        app,
        "POST",
        "/api/v1/auth/passkeys/registration/finish",
        Some(json!({"ceremony_id": start.body["ceremony_id"], "name": name, "credential": credential})),
        &[("cookie", cookie)],
    )
    .await
}

/// Starts a passkey sign-in: its ceremony id and the options for the authenticator.
async fn start_sign_in(app: &TestApp) -> (Value, Value) {
    let start = send(app, "POST", "/api/v1/auth/passkeys/sign-in", None, &[]).await;
    assert_eq!(start.status, StatusCode::OK, "{:?}", start.body);
    assert_eq!(start.body["options"]["mediation"], "conditional");
    (
        start.body["ceremony_id"].clone(),
        start.body["options"].clone(),
    )
}

async fn finish_sign_in(app: &TestApp, ceremony_id: &Value, credential: Value) -> Reply {
    send(
        app,
        "POST",
        "/api/v1/auth/passkeys/sign-in/finish",
        Some(json!({"ceremony_id": ceremony_id, "credential": credential, "delivery": "token"})),
        &[],
    )
    .await
}

#[tokio::test]
async fn passkeys_are_off_on_an_ip_origin() {
    let app = test_app().await;
    let cookie = set_up_admin(&app).await;
    let start = send(&app, "POST", "/api/v1/auth/passkeys/sign-in", None, &[]).await;
    assert_eq!(start.status, StatusCode::FORBIDDEN);
    assert_eq!(start.body["code"], "passkeys_unavailable");
    let register = send(
        &app,
        "POST",
        "/api/v1/auth/passkeys/registration",
        None,
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(register.body["code"], "passkeys_unavailable");
}

#[tokio::test]
async fn adds_a_passkey_and_signs_in_with_it() {
    let app = test_app_at(PASSKEY_ORIGIN).await;
    let cookie = set_up_admin(&app).await;
    let mut passkey = SoftPasskey::new(PASSKEY_ORIGIN, 7);

    let added = register(&app, &cookie, &mut passkey, "  Laptop ").await;
    assert_eq!(added.status, StatusCode::OK, "{:?}", added.body);
    assert_eq!(added.body["name"], "Laptop");
    assert_eq!(added.body["last_used_at"], Value::Null);

    let (ceremony_id, options) = start_sign_in(&app).await;
    let signed_in = finish_sign_in(&app, &ceremony_id, passkey.get(&options)).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{:?}", signed_in.body);
    assert_eq!(signed_in.body["user"]["email"], "admin@example.com");
    let bearer = format!("Bearer {}", signed_in.body["token"].as_str().unwrap());
    let me = send(
        &app,
        "GET",
        "/api/v1/auth/me",
        None,
        &[("authorization", &bearer)],
    )
    .await;
    assert_eq!(me.status, StatusCode::OK);

    // A ceremony finishes once, even with a fresh, valid assertion.
    let replay = finish_sign_in(&app, &ceremony_id, passkey.get(&options)).await;
    assert_eq!(replay.status, StatusCode::BAD_REQUEST);
    assert_eq!(replay.body["code"], "passkey_expired");

    let list = send(
        &app,
        "GET",
        "/api/v1/auth/passkeys",
        None,
        &[("cookie", &cookie)],
    )
    .await;
    let list = list.body.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0]["last_used_at"].is_i64());
}

#[tokio::test]
async fn the_same_passkey_is_added_once() {
    let app = test_app_at(PASSKEY_ORIGIN).await;
    let cookie = set_up_admin(&app).await;
    let mut passkey = SoftPasskey::new(PASSKEY_ORIGIN, 7);
    assert_eq!(
        register(&app, &cookie, &mut passkey, "").await.body["name"],
        "Passkey"
    );

    let start = send(
        &app,
        "POST",
        "/api/v1/auth/passkeys/registration",
        None,
        &[("cookie", &cookie)],
    )
    .await;
    // The browser is told to skip authenticators that already have one.
    assert_eq!(
        start.body["options"]["publicKey"]["excludeCredentials"][0]["id"],
        passkey.credential_id_b64()
    );
    // And refused if it answers anyway.
    let again = register(&app, &cookie, &mut passkey, "Again").await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    assert_eq!(again.body["code"], "passkey_invalid");
    let list = send(
        &app,
        "GET",
        "/api/v1/auth/passkeys",
        None,
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(list.body.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn refuses_forged_or_cloned_passkeys() {
    let app = test_app_at(PASSKEY_ORIGIN).await;
    let cookie = set_up_admin(&app).await;
    let mut passkey = SoftPasskey::new(PASSKEY_ORIGIN, 7);
    register(&app, &cookie, &mut passkey, "Laptop").await;

    // Same credential id, different key.
    let mut forged = SoftPasskey::new(PASSKEY_ORIGIN, 9);
    forged.credential_id.clone_from(&passkey.credential_id);
    forged.user_handle.clone_from(&passkey.user_handle);
    let (ceremony_id, options) = start_sign_in(&app).await;
    let reply = finish_sign_in(&app, &ceremony_id, forged.get(&options)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    // The right key, but a user handle naming someone else.
    let mut wrong_user = SoftPasskey::new(PASSKEY_ORIGIN, 7);
    wrong_user.user_handle = vec![0; 16];
    let (ceremony_id, options) = start_sign_in(&app).await;
    let reply = finish_sign_in(&app, &ceremony_id, wrong_user.get(&options)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    // Signed for another site.
    let mut phished = SoftPasskey::new("http://localhost.evil.example", 7);
    phished.user_handle.clone_from(&passkey.user_handle);
    let (ceremony_id, options) = start_sign_in(&app).await;
    let reply = finish_sign_in(&app, &ceremony_id, phished.get(&options)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    // A signature counter that went backwards means a copy of the key.
    passkey.counter = 10;
    let (ceremony_id, options) = start_sign_in(&app).await;
    let reply = finish_sign_in(&app, &ceremony_id, passkey.get(&options)).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    passkey.counter = 5;
    let (ceremony_id, options) = start_sign_in(&app).await;
    let reply = finish_sign_in(&app, &ceremony_id, passkey.get(&options)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_removed_passkey_no_longer_signs_in() {
    let app = test_app_at(PASSKEY_ORIGIN).await;
    let cookie = set_up_admin(&app).await;
    let mut passkey = SoftPasskey::new(PASSKEY_ORIGIN, 7);
    let added = register(&app, &cookie, &mut passkey, "Laptop").await;
    let path = format!(
        "/api/v1/auth/passkeys/{}",
        added.body["id"].as_str().unwrap()
    );

    let removed = send(&app, "DELETE", &path, None, &[("cookie", &cookie)]).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
    let again = send(&app, "DELETE", &path, None, &[("cookie", &cookie)]).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);

    let (ceremony_id, options) = start_sign_in(&app).await;
    let reply = finish_sign_in(&app, &ceremony_id, passkey.get(&options)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}
