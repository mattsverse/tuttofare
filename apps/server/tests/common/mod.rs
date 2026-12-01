//! Shared setup for the integration tests: an app on a temp SQLite database, signed in as the
//! first admin, with `tests/fixtures/fake-pi` standing in for pi, `tests/fixtures/fake-docker`
//! for docker, [`fake_boat`] for the boat.dev API and [`fake_chat`] for Telegram, Discord and Slack.
#![allow(
    dead_code,
    reason = "each test binary uses a different subset of the helpers"
)]
pub(crate) mod fake_boat;
pub(crate) mod fake_chat;
pub(crate) mod fake_infisical;

use std::path::PathBuf;
use std::time::Duration;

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

const ORIGIN: &str = "http://127.0.0.1:8888";
const SETUP_TOKEN: &str = "setup-token";

pub(crate) struct TestApp {
    pub router: Router,
    pub db: Db,
    pub agents: Supervisor,
    pub computers: Computers,
    pub connectors: Connectors,
    /// The fake docker's state: `containers/<name>/` and a `log` of lifecycle commands.
    pub docker_state: PathBuf,
    pub boat: fake_boat::FakeBoat,
    pub chat: fake_chat::FakeChat,
    pub channels: Channels,
    pub cookie: String,
    /// The first user's personal space.
    pub space: String,
    pub dir: tempfile::TempDir,
}

pub(crate) async fn test_app() -> TestApp {
    build(false).await
}

/// [`test_app`] on a server with a boat OAuth app, so spaces can sign in to boat.
pub(crate) async fn test_app_with_boat_sign_in() -> TestApp {
    build(true).await
}

async fn build(boat_sign_in: bool) -> TestApp {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("test.db").display());
    let db = Db::connect(&url).await.unwrap();
    db.migrate().await.unwrap();
    let fake_pi = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-pi");
    let cipher = Cipher::random();
    let scheduler = Scheduler::new();
    let docker_state = dir.path().join("docker");
    let boat = fake_boat::FakeBoat::start(dir.path().join("boat-home")).await;
    let computers = Computers::new(
        db.clone(),
        cipher.clone(),
        Providers::new(&ComputerArgs {
            docker_bin: fake_docker(dir.path(), &docker_state),
            docker_image: "ubuntu:24.04".into(),
            boat_api_url: boat.url.clone(),
            boat_client_id: boat_sign_in.then(|| fake_boat::CLIENT_ID.to_owned()),
            boat_client_secret: boat_sign_in.then(|| fake_boat::CLIENT_SECRET.to_owned()),
            boat_oauth_issuer: boat.issuer.clone(),
        }),
    );
    let connectors = Connectors::new(db.clone(), cipher.clone(), ORIGIN).unwrap();
    let secrets = Secrets::new(db.clone(), cipher.clone()).unwrap();
    let agents = Supervisor::new(
        db.clone(),
        Runtime::new(RuntimeArgs {
            runtime_dir: dir.path().join("runtimes"),
            pi_bin: Some(fake_pi),
        }),
        secrets.clone(),
        scheduler.clone(),
        computers.clone(),
        connectors.clone(),
        &dir.path().join("agents"),
    )
    .unwrap();
    let chat = fake_chat::FakeChat::start().await;
    let channels = Channels::new(
        db.clone(),
        cipher.clone(),
        agents.clone(),
        ORIGIN,
        ChannelArgs {
            telegram_api_url: chat.telegram_url(),
            discord_api_url: chat.discord_url(),
            slack_api_url: chat.slack_url(),
        },
    )
    .unwrap();
    channels.spawn().await.unwrap();
    let router = app::router(AppState {
        db: db.clone(),
        config: Config::new(ORIGIN),
        passkeys: Passkeys::new(ORIGIN),
        setup: SetupGate::with_token(SETUP_TOKEN.into()),
        cipher,
        secrets,
        agents: agents.clone(),
        scheduler,
        computers: computers.clone(),
        connectors: connectors.clone(),
        channels: channels.clone(),
    });
    let mut app = TestApp {
        router,
        db,
        agents,
        computers,
        connectors,
        docker_state,
        boat,
        chat,
        channels,
        cookie: String::new(),
        space: String::new(),
        dir,
    };
    set_up_first_admin(&mut app).await;
    app
}

/// Completes setup as the first admin, keeping their session cookie and personal space.
async fn set_up_first_admin(app: &mut TestApp) {
    let response = app
        .router
        .clone()
        .oneshot(json_request(
            "POST",
            "/api/v1/auth/setup",
            Some(json!({"token": SETUP_TOKEN, "email": "a@example.com", "name": "A", "password": "correct horse battery"})),
            "",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .clone_into(&mut app.cookie);
    let (_, spaces) = app.call("GET", "/api/v1/spaces", None).await;
    spaces[0]["id"].as_str().unwrap().clone_into(&mut app.space);
}

/// A `docker` for one test: the fake, keeping its state in `state`.
fn fake_docker(dir: &std::path::Path, state: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-docker");
    let path = dir.join("fake-docker");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\nFAKE_DOCKER_STATE='{}' exec '{}' \"$@\"\n",
            state.display(),
            fixture.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

pub(crate) fn json_request(
    method: &str,
    path: &str,
    body: Option<Value>,
    cookie: &str,
) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(path);
    if !cookie.is_empty() {
        request = request.header(header::COOKIE, cookie);
    }
    match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => request.body(Body::empty()),
    }
    .unwrap()
}

impl TestApp {
    /// `path` under the API of the first user's space, such as `/agents`.
    pub(crate) fn s(&self, path: &str) -> String {
        format!("/api/v1/spaces/{}{path}", self.space)
    }

    pub(crate) async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        self.call_as(&self.cookie, method, path, body).await
    }

    /// [`Self::call`] with another session cookie (empty for none).
    pub(crate) async fn call_as(
        &self,
        cookie: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let response = self
            .router
            .clone()
            .oneshot(json_request(method, path, body, cookie))
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Creates an account with an invite link and returns its session cookie.
    pub(crate) async fn sign_up(&self, invite_url: &str, email: &str) -> String {
        let token = invite_url.split_once("token=").unwrap().1;
        let response = self
            .router
            .clone()
            .oneshot(json_request(
                "POST",
                "/api/v1/auth/sign-up",
                Some(json!({"invite_token": token, "email": email, "name": "B", "password": "correct horse battery"})),
                "",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }

    /// Polls the agent until `check` accepts its status.
    pub(crate) async fn wait_for(&self, id: &str, check: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let (_, agent) = self
                .call("GET", &format!("/api/v1/agents/{id}"), None)
                .await;
            if check(&agent["status"]) {
                return agent;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out; last status {}",
                agent["status"]
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Stores a secret of the first user's space.
    pub(crate) async fn put_secret(&self, name: &str, value: &str) {
        let (status, body) = self
            .call(
                "PUT",
                &self.s(&format!("/secrets/{name}")),
                Some(json!({"value": value})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    /// Creates an agent on `model` without adding any secret.
    pub(crate) async fn create_agent_on(&self, model: &str) -> String {
        let (status, agent) = self
            .call(
                "POST",
                &self.s("/agents"),
                Some(json!({"name": "Scout", "model": model, "instructions": "Be brief."})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{agent}");
        agent["id"].as_str().unwrap().to_owned()
    }

    pub(crate) async fn create_agent(&self) -> String {
        self.call(
            "PUT",
            &self.s("/secrets/ANTHROPIC_API_KEY"),
            Some(json!({"value": "sk-test"})),
        )
        .await;
        let (status, agent) = self
            .call(
                "POST",
                &self.s("/agents"),
                Some(json!({"name": "Scout", "model": "anthropic/claude-sonnet-5-5", "instructions": "Be brief."})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{agent}");
        agent["id"].as_str().unwrap().to_owned()
    }

    /// Sends a raw body without the session cookie, as a webhook sender would.
    pub(crate) async fn post_anonymous(
        &self,
        path: &str,
        content_type: &str,
        body: &str,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body.to_owned()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// The prompt commands the fake pi of an agent received, oldest first.
    pub(crate) fn prompts(&self, agent_id: &str) -> Vec<Value> {
        let path = self
            .dir
            .path()
            .join("agents")
            .join(agent_id)
            .join("home/prompts");
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Waits until the agent's fake pi has received `count` prompts.
    pub(crate) async fn wait_for_prompts(&self, agent_id: &str, count: usize) -> Vec<Value> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let prompts = self.prompts(agent_id);
            if prompts.len() >= count {
                return prompts;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "only {} prompts",
                prompts.len()
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// The agent's AG-UI stream, followed live over SSE from `offset` (`-1` for the start).
    pub(crate) async fn agui_stream(&self, agent_id: &str) -> AguiStream {
        self.agui_stream_from(agent_id, "-1").await
    }

    pub(crate) async fn agui_stream_from(&self, agent_id: &str, offset: &str) -> AguiStream {
        let response = self
            .router
            .clone()
            .oneshot(json_request(
                "GET",
                &format!("/api/v1/agents/{agent_id}/events?offset={offset}&live=sse"),
                None,
                &self.cookie,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        AguiStream {
            body: response.into_body(),
            buffer: String::new(),
            pending: std::collections::VecDeque::new(),
        }
    }
}

/// An agent's AG-UI event stream (`GET /api/v1/agents/{id}/events`), read as Durable Streams
/// SSE: `data` events carry arrays of AG-UI events, `control` events the offset after them.
pub(crate) struct AguiStream {
    body: Body,
    buffer: String,
    /// Events received and not yet returned.
    pending: std::collections::VecDeque<Value>,
}

impl AguiStream {
    /// Events up to and including the first that `stop` accepts. Fails after 10 seconds.
    pub(crate) async fn until(
        &mut self,
        stop: impl Fn(&Value) -> bool + Send + Sync,
    ) -> Vec<Value> {
        let mut events = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                while let Some(event) = self.pending.pop_front() {
                    let done = stop(&event);
                    events.push(event);
                    if done {
                        return;
                    }
                }
                while let Some(end) = self.buffer.find("\n\n") {
                    let frame: String = self.buffer.drain(..end + 2).collect();
                    let kind = frame.lines().find_map(|line| line.strip_prefix("event: "));
                    let Some(data) = frame.lines().find_map(|line| line.strip_prefix("data: "))
                    else {
                        continue;
                    };
                    let data: Value = serde_json::from_str(data).unwrap();
                    match kind {
                        Some("data") => self
                            .pending
                            .extend(data.as_array().expect("data is an array").iter().cloned()),
                        Some("control") => assert!(data["streamNextOffset"].is_string()),
                        other => panic!("unexpected SSE event {other:?}"),
                    }
                }
                if !self.pending.is_empty() {
                    continue;
                }
                let frame = self.body.frame().await.unwrap().unwrap();
                if let Some(data) = frame.data_ref() {
                    self.buffer.push_str(std::str::from_utf8(data).unwrap());
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("stream stalled after {events:?}"));
        events
    }
}

pub(crate) fn is_state(state: &'static str) -> impl Fn(&Value) -> bool {
    move |status| status["state"] == state
}

/// Serves the app on a real port, which a WebSocket upgrade needs.
pub(crate) async fn serve(app: &TestApp) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = app.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    address
}

pub(crate) async fn open_screen(
    app: &TestApp,
    address: std::net::SocketAddr,
    agent: &str,
    origin: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio_tungstenite::tungstenite::Error,
> {
    open_screen_as(&app.cookie, address, agent, origin).await
}

/// [`open_screen`] signed in with `cookie`.
pub(crate) async fn open_screen_as(
    cookie: &str,
    address: std::net::SocketAddr,
    agent: &str,
    origin: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio_tungstenite::tungstenite::Error,
> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://{address}/api/v1/agents/{agent}/computer/screen")
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert("cookie", cookie.parse().unwrap());
    headers.insert("origin", origin.parse().unwrap());
    tokio_tungstenite::connect_async(request)
        .await
        .map(|(socket, _)| socket)
}

pub(crate) fn status_of(error: &tokio_tungstenite::tungstenite::Error) -> StatusCode {
    match error {
        tokio_tungstenite::tungstenite::Error::Http(response) => response.status(),
        other => panic!("not an HTTP refusal: {other}"),
    }
}
