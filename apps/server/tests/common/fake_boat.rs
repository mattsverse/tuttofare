//! A stand-in for the boat.dev API: sandboxes in memory and a log of lifecycle calls. Commands run
//! for real with `sh`, in `home` instead of the box's `/root`, so the provider's quoting and its
//! staging of standard input are tested end to end.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

pub(crate) const KEY: &str = "boat_test_key";
/// What the provider puts before every command to run it as root in `/root`.
const AS_ROOT: &str = r#"sudo -n -H -- sh -c 'cd /root 2>/dev/null || cd; exec "$@"' sh "#;

#[derive(Default)]
struct Inner {
    sandboxes: HashMap<String, String>,
    log: Vec<String>,
    commands: Vec<String>,
    next: u32,
}

#[derive(Clone, Default)]
pub(crate) struct FakeBoat {
    inner: Arc<Mutex<Inner>>,
    pub url: String,
    /// Stands in for the box's `/root`.
    pub home: PathBuf,
}

impl FakeBoat {
    pub(crate) async fn start(home: PathBuf) -> Self {
        std::fs::create_dir_all(&home).unwrap();
        let mut boat = Self {
            home,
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
            .with_state(boat.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        boat.url = format!("http://{}/api/v1", listener.local_addr().unwrap());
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
}

fn refuse(status: StatusCode, code: &str) -> Response {
    let body = json!({"ok": false, "type": "sandbox.error", "status": status.as_u16(), "code": code, "message": code, "error": {"code": code}});
    (status, Json(body)).into_response()
}

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        == Some(&format!("Bearer {KEY}"))
}

async fn me(headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    Json(json!({"ok": true, "user": {"email": "person@boat.test"}})).into_response()
}

async fn create(
    State(boat): State<FakeBoat>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !authorized(&headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let id = {
        let mut inner = boat.inner.lock().unwrap();
        inner.next += 1;
        let id = format!("bx_{}", inner.next);
        inner.sandboxes.insert(id.clone(), "provisioning".into());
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
    if !authorized(&headers) {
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
    if !authorized(headers) {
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
    if !authorized(&headers) {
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
    if !authorized(&headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if boat.state(&id).as_deref() != Some("ready") {
        return refuse(StatusCode::BAD_REQUEST, "machine_not_running");
    }
    Json(json!({"ok": true, "type": "desktop.url", "desktopUrl": format!("https://desktop.boat.test/stream.html#token={id}")}))
        .into_response()
}
