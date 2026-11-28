//! A stand-in for the boat.dev API: sandboxes in memory and a log of lifecycle calls. Commands run
//! for real with `sh`, in `home` instead of the box's `/root`, so the provider's quoting and its
//! staging of standard input are tested end to end.
//!
//! It is also boat's OAuth server: [`FakeBoat::consent`] plays the person allowing access, the
//! token endpoint checks PKCE and rotates refresh tokens, and reusing an old refresh token ends the
//! connection, as boat does.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

pub(crate) const KEY: &str = "boat_test_key";
pub(crate) const CLIENT_ID: &str = "boatapp_test";
pub(crate) const CLIENT_SECRET: &str = "boatsecret_test";
/// What the provider puts before every command to run it as root in `/root`.
const AS_ROOT: &str = r#"sudo -n -H -- sh -c 'cd /root 2>/dev/null || cd; exec "$@"' sh "#;

#[derive(Default)]
struct Inner {
    sandboxes: HashMap<String, String>,
    /// Sandboxes made with the API key rather than a sign-in.
    made_with_key: std::collections::HashSet<String>,
    log: Vec<String>,
    commands: Vec<String>,
    next: u32,
    oauth: OAuthState,
}

#[derive(Default)]
struct OAuthState {
    /// Authorization codes: code → (PKCE challenge, granted scope).
    codes: HashMap<String, (String, String)>,
    /// The live connection's tokens, when there is one, and the scopes it was granted.
    access: Option<String>,
    scope: String,
    refresh: Option<String>,
    /// Refresh tokens already rotated away.
    old_refresh: Vec<String>,
    expires_in: Option<i64>,
    next: u32,
    /// How often an old refresh token came back, which would end a real connection.
    reused: u32,
    log: Vec<String>,
    /// The last rotation: the refresh token it replaced and its answer. boat answers that token
    /// again for a minute, for a client that lost the answer.
    last_rotation: Option<(String, Value, std::time::Instant)>,
    /// Renewals wait this long before boat looks at them.
    refresh_delay: Option<std::time::Duration>,
    /// Renewals that arrived, counted before their delay.
    refreshes_arrived: u32,
    /// The next renewal is answered with this status (and `Retry-After`) and not acted on.
    refuse_next_refresh: Option<(StatusCode, Option<u64>)>,
    /// The next this many renewals are acted on, but their answers are lost (a 502).
    lose_refreshes: u32,
    /// The next renewal is acted on, but its answer is cut off after a 200.
    truncate_next_refresh: bool,
    /// The next resend of a just-rotated refresh token is answered 429 with this `Retry-After`.
    throttle_next_resend: Option<u64>,
    /// The answer to the next code exchange is held this long after boat issued its tokens.
    hold_next_code_answer: Option<std::time::Duration>,
}

#[derive(Clone, Default)]
pub(crate) struct FakeBoat {
    inner: Arc<Mutex<Inner>>,
    pub url: String,
    /// The OAuth issuer, `http://<addr>`.
    pub issuer: String,
    /// Stands in for the box's `/root`.
    pub home: PathBuf,
}

impl FakeBoat {
    pub(crate) async fn start(home: PathBuf) -> Self {
        std::fs::create_dir_all(&home).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let boat = Self {
            home,
            url: format!("http://{addr}/api/v1"),
            issuer: format!("http://{addr}"),
            ..Self::default()
        };
        let app = Router::new()
            .route("/api/v1/me", get(me))
            .route("/api/v1/sandboxes", post(create))
            .route("/api/v1/sandboxes/{id}", get(sandbox).delete(delete))
            .route("/api/v1/sandboxes/{id}/stop", post(stop))
            .route("/api/v1/sandboxes/{id}/resume", post(resume))
            .route("/api/v1/sandboxes/{id}/commands", post(command))
            .route("/api/v1/sandboxes/{id}/desktop", post(desktop))
            .route("/.well-known/oauth-authorization-server", get(metadata))
            .route("/oauth2/token", post(token))
            .route("/oauth2/revoke", post(revoke))
            .with_state(boat.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        boat
    }

    /// Lifecycle calls, such as `create bx_1` or `stop bx_1`.
    pub(crate) fn log(&self) -> Vec<String> {
        self.inner.lock().unwrap().log.clone()
    }

    /// The shell strings of every command run.
    pub(crate) fn commands(&self) -> Vec<String> {
        self.inner.lock().unwrap().commands.clone()
    }

    /// The boat state of a sandbox, such as `ready` or `archived`.
    pub(crate) fn state(&self, id: &str) -> Option<String> {
        self.inner.lock().unwrap().sandboxes.get(id).cloned()
    }

    /// The person allows access on boat's consent screen for the sign-in at `authorization_url`,
    /// keeping `scope` ticked. Returns the code boat sends back.
    pub(crate) fn consent(&self, authorization_url: &str, scope: &str) -> String {
        let url = reqwest::Url::parse(authorization_url).unwrap();
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.path(), "/oauth2/authorize");
        assert_eq!(query["client_id"], CLIENT_ID);
        assert_eq!(query["code_challenge_method"], "S256");
        let mut inner = self.inner.lock().unwrap();
        inner.oauth.next += 1;
        let code = format!("code_{}", inner.oauth.next);
        inner.oauth.codes.insert(
            code.clone(),
            (query["code_challenge"].clone(), scope.to_owned()),
        );
        code
    }

    /// How long new access tokens last, in seconds. 0 makes every use renew them.
    pub(crate) fn set_expires_in(&self, seconds: i64) {
        self.inner.lock().unwrap().oauth.expires_in = Some(seconds);
    }

    /// Stops taking the current access token, as when it was renewed elsewhere.
    pub(crate) fn drop_access_token(&self) {
        self.inner.lock().unwrap().oauth.access = None;
    }

    /// Ends the connection, as when the person disconnects the app on boat.
    pub(crate) fn disconnect_app(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.oauth.access = None;
        inner.oauth.refresh = None;
    }

    /// Renewals wait `delay` before boat looks at them.
    pub(crate) fn delay_refreshes(&self, delay: std::time::Duration) {
        self.inner.lock().unwrap().oauth.refresh_delay = Some(delay);
    }

    /// Renewals that reached boat so far, including ones still delayed.
    pub(crate) fn refreshes_arrived(&self) -> u32 {
        self.inner.lock().unwrap().oauth.refreshes_arrived
    }

    /// Answers the next renewal with `status` without acting on it.
    pub(crate) fn refuse_next_refresh(&self, status: StatusCode, retry_after: Option<u64>) {
        self.inner.lock().unwrap().oauth.refuse_next_refresh = Some((status, retry_after));
    }

    /// Acts on the next `count` renewals but loses their answers.
    pub(crate) fn lose_refreshes(&self, count: u32) {
        self.inner.lock().unwrap().oauth.lose_refreshes = count;
    }

    /// Issues the tokens of the next code exchange at once but holds its answer for `delay`.
    pub(crate) fn hold_next_code_answer(&self, delay: std::time::Duration) {
        self.inner.lock().unwrap().oauth.hold_next_code_answer = Some(delay);
    }

    /// Answers the next resend of a just-rotated refresh token with 429 and `Retry-After`.
    pub(crate) fn throttle_next_resend(&self, retry_after: u64) {
        self.inner.lock().unwrap().oauth.throttle_next_resend = Some(retry_after);
    }

    /// Whether the live sign-in was granted `scope`.
    fn granted(&self, scope: &str) -> bool {
        self.inner
            .lock()
            .unwrap()
            .oauth
            .scope
            .split_whitespace()
            .any(|granted| granted == scope)
    }

    /// Acts on the next renewal but cuts its answer off after a 200.
    pub(crate) fn truncate_next_refresh(&self) {
        self.inner.lock().unwrap().oauth.truncate_next_refresh = true;
    }

    /// Token calls, such as `authorization_code`, `refresh_token` or `revoke`.
    pub(crate) fn oauth_log(&self) -> Vec<String> {
        self.inner.lock().unwrap().oauth.log.clone()
    }

    /// How often an old refresh token was sent again.
    pub(crate) fn reused_refresh_tokens(&self) -> u32 {
        self.inner.lock().unwrap().oauth.reused
    }
}

async fn metadata(State(boat): State<FakeBoat>) -> Json<Value> {
    let issuer = &boat.issuer;
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth2/authorize"),
        "token_endpoint": format!("{issuer}/oauth2/token"),
        "revocation_endpoint": format!("{issuer}/oauth2/revoke"),
        "code_challenge_methods_supported": ["S256"],
        "authorization_response_iss_parameter_supported": true,
    }))
}

fn oauth_error(error: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": error, "error_description": error})),
    )
        .into_response()
}

async fn token(
    State(boat): State<FakeBoat>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if form.get("grant_type").map(String::as_str) == Some("refresh_token") {
        let delay = {
            let oauth = &mut boat.inner.lock().unwrap().oauth;
            oauth.refreshes_arrived += 1;
            oauth.refresh_delay
        };
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
    }
    let (answer, hold) = issue(&boat, &form);
    if let Some(hold) = hold {
        tokio::time::sleep(hold).await;
    }
    answer
}

/// boat's token endpoint, and how long to hold its answer.
fn issue(
    boat: &FakeBoat,
    form: &HashMap<String, String>,
) -> (Response, Option<std::time::Duration>) {
    let field = |name: &str| form.get(name).map(String::as_str);
    if field("client_id") != Some(CLIENT_ID) || field("client_secret") != Some(CLIENT_SECRET) {
        return (
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "invalid_client"})),
            )
                .into_response(),
            None,
        );
    }
    let mut inner = boat.inner.lock().unwrap();
    let oauth = &mut inner.oauth;
    let grant = field("grant_type").unwrap_or_default().to_owned();
    oauth.log.push(grant.clone());
    let scope = match grant.as_str() {
        "authorization_code" => {
            let Some((challenge, scope)) = oauth.codes.remove(field("code").unwrap_or_default())
            else {
                return (oauth_error("invalid_grant"), None);
            };
            let verifier = field("code_verifier").unwrap_or_default();
            if URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())) != challenge {
                return (oauth_error("invalid_grant"), None);
            }
            scope.clone_into(&mut oauth.scope);
            Some(scope)
        }
        "refresh_token" => {
            if let Some(answer) =
                answer_without_rotating(oauth, field("refresh_token").unwrap_or_default())
            {
                return (answer, None);
            }
            None
        }
        _ => return (oauth_error("unsupported_grant_type"), None),
    };
    oauth.next += 1;
    let access = format!("boat_at_{}", oauth.next);
    let refresh = format!("boatrt_{}", oauth.next);
    oauth.access = Some(access.clone());
    oauth.refresh = Some(refresh.clone());
    let mut body = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": oauth.expires_in.unwrap_or(3600),
        "refresh_token": refresh,
    });
    if let Some(scope) = scope {
        body["scope"] = Value::String(scope);
    }
    if grant == "refresh_token" {
        let replaced = field("refresh_token").unwrap_or_default().to_owned();
        if oauth
            .last_rotation
            .as_ref()
            .is_none_or(|(old, _, _)| *old != replaced)
        {
            oauth.last_rotation = Some((replaced, body.clone(), std::time::Instant::now()));
        }
        if oauth.lose_refreshes > 0 {
            oauth.lose_refreshes -= 1;
            return (StatusCode::BAD_GATEWAY.into_response(), None);
        }
        if std::mem::take(&mut oauth.truncate_next_refresh) {
            return (
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"access_token": "boat_at_"#,
                )
                    .into_response(),
                None,
            );
        }
        drop(inner);
        (Json(body).into_response(), None)
    } else {
        oauth.last_rotation = None;
        let hold = oauth.hold_next_code_answer.take();
        drop(inner);
        (Json(body).into_response(), hold)
    }
}

/// boat's answer to a renewal with `sent` when it does not rotate the tokens now.
fn answer_without_rotating(oauth: &mut OAuthState, sent: &str) -> Option<Response> {
    let sent = sent.to_owned();
    if let Some((status, retry_after)) = oauth.refuse_next_refresh.take() {
        let mut response = (status, Json(json!({"error": "slow_down"}))).into_response();
        if let Some(seconds) = retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, seconds.into());
        }
        return Some(response);
    }
    if let Some((replaced, answer, at)) = &oauth.last_rotation
        && *replaced == sent
        && at.elapsed() < std::time::Duration::from_mins(1)
    {
        // The same refresh token again, within boat's grace minute: the same answer.
        if let Some(seconds) = oauth.throttle_next_resend.take() {
            let mut response = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error": "slow_down"})),
            )
                .into_response();
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, seconds.into());
            return Some(response);
        }
        if oauth.lose_refreshes > 0 {
            oauth.lose_refreshes -= 1;
            return Some(StatusCode::BAD_GATEWAY.into_response());
        }
        return Some(Json(answer.clone()).into_response());
    }
    if oauth.old_refresh.contains(&sent) {
        // boat ends the connection when a rotated refresh token comes back.
        oauth.reused += 1;
        oauth.access = None;
        oauth.refresh = None;
        return Some(oauth_error("invalid_grant"));
    }
    if oauth.refresh.as_deref() != Some(sent.as_str()) {
        return Some(oauth_error("invalid_grant"));
    }
    oauth.old_refresh.push(sent);
    None
}

async fn revoke(
    State(boat): State<FakeBoat>,
    Form(form): Form<HashMap<String, String>>,
) -> StatusCode {
    {
        let oauth = &mut boat.inner.lock().unwrap().oauth;
        oauth.log.push("revoke".into());
        if form.get("token") == oauth.refresh.as_ref() {
            oauth.access = None;
            oauth.refresh = None;
        }
    }
    StatusCode::OK
}

fn refuse(status: StatusCode, code: &str) -> Response {
    let body = json!({"ok": false, "type": "sandbox.error", "status": status.as_u16(), "code": code, "message": code, "error": {"code": code}});
    (status, Json(body)).into_response()
}

/// Whether the request carries a sign-in's token rather than the API key.
fn signed_in(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value != format!("Bearer {KEY}"))
}

fn authorized_with(boat: &FakeBoat, headers: &HeaderMap) -> bool {
    let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return false;
    };
    token == KEY || boat.inner.lock().unwrap().oauth.access.as_deref() == Some(token)
}

async fn me(State(boat): State<FakeBoat>, headers: HeaderMap) -> Response {
    if !authorized_with(&boat, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    Json(json!({"ok": true, "user": {"email": "person@boat.test"}})).into_response()
}

async fn create(
    State(boat): State<FakeBoat>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !authorized_with(&boat, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    // A sign-in starts boxes from saved snapshots only with `snapshot.read`.
    let signed_in = signed_in(&headers);
    if body.get("from").is_some() && signed_in && !boat.granted("snapshot.read") {
        return refuse(StatusCode::FORBIDDEN, "insufficient_scope");
    }
    let id = {
        let mut inner = boat.inner.lock().unwrap();
        inner.next += 1;
        let id = format!("bx_{}", inner.next);
        inner.sandboxes.insert(id.clone(), "provisioning".into());
        if !signed_in {
            inner.made_with_key.insert(id.clone());
        }
        inner.log.push(format!("create {id} {body}"));
        drop(inner);
        id
    };
    (
        StatusCode::ACCEPTED,
        Json(json!({"ok": true, "sandbox": {"id": id, "state": "provisioning"}})),
    )
        .into_response()
}

async fn sandbox(
    State(boat): State<FakeBoat>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !authorized_with(&boat, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let state = {
        let mut inner = boat.inner.lock().unwrap();
        let Some(state) = inner.sandboxes.get_mut(&id) else {
            return refuse(StatusCode::NOT_FOUND, "not_found");
        };
        // Starting takes no time here.
        if state == "provisioning" {
            "ready".clone_into(state);
        }
        let state = state.clone();
        drop(inner);
        state
    };
    Json(json!({"ok": true, "sandbox": {"id": id, "state": state}})).into_response()
}

fn transition(boat: &FakeBoat, headers: &HeaderMap, id: &str, action: &str, to: &str) -> Response {
    if !authorized_with(boat, headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    {
        let mut inner = boat.inner.lock().unwrap();
        let Some(state) = inner.sandboxes.get_mut(id) else {
            return refuse(StatusCode::NOT_FOUND, "not_found");
        };
        to.clone_into(state);
        inner.log.push(format!("{action} {id}"));
        drop(inner);
    }
    (StatusCode::ACCEPTED, Json(json!({"ok": true}))).into_response()
}

async fn stop(
    State(boat): State<FakeBoat>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    transition(&boat, &headers, &id, "stop", "archived")
}

async fn resume(
    State(boat): State<FakeBoat>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    transition(&boat, &headers, &id, "resume", "ready")
}

async fn delete(
    State(boat): State<FakeBoat>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if headers
        .get("x-ascii-confirm-delete")
        .and_then(|value| value.to_str().ok())
        != Some(id.as_str())
    {
        return refuse(StatusCode::BAD_REQUEST, "confirmation_required");
    }
    // `sandbox.delete-own` reaches only what the sign-in made itself.
    let made_with_key = boat.inner.lock().unwrap().made_with_key.contains(&id);
    if signed_in(&headers) && made_with_key && !boat.granted("sandbox.delete") {
        return refuse(StatusCode::FORBIDDEN, "insufficient_scope");
    }
    let response = transition(&boat, &headers, &id, "delete", "deleted");
    boat.inner.lock().unwrap().sandboxes.remove(&id);
    response
}

async fn command(
    State(boat): State<FakeBoat>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if !authorized_with(&boat, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let command = body["command"].as_str().unwrap_or_default().to_owned();
    {
        let mut inner = boat.inner.lock().unwrap();
        match inner.sandboxes.get(&id).map(String::as_str) {
            None => return refuse(StatusCode::NOT_FOUND, "not_found"),
            Some("ready" | "idle" | "running") => {}
            Some(_) => return refuse(StatusCode::CONFLICT, "sandbox_not_ready"),
        }
        inner.commands.push(command.clone());
    }
    // Run as this user in `home`, in place of root in `/root`.
    let local = command.replacen(AS_ROOT, r#"sh -c 'cd "$HOME"; exec "$@"' sh "#, 1);
    let home = boat.home.clone();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("sh")
            .arg("-c")
            .arg(local)
            .env("HOME", &home)
            .current_dir(&home)
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    Json(json!({
        "ok": true, "type": "command.finished", "success": output.status.success(),
        "exitCode": output.status.code(),
        "stdout": String::from_utf8_lossy(&output.stdout),
        "stderr": String::from_utf8_lossy(&output.stderr),
        "timedOut": false,
    }))
    .into_response()
}

async fn desktop(
    State(boat): State<FakeBoat>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !authorized_with(&boat, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if boat.state(&id).as_deref() != Some("ready") {
        return refuse(StatusCode::BAD_REQUEST, "machine_not_running");
    }
    Json(json!({"ok": true, "type": "desktop.url", "desktopUrl": format!("https://desktop.boat.test/stream.html#token={id}")}))
        .into_response()
}
