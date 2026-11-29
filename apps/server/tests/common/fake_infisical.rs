//! A stand-in for Infisical: Universal Auth sign-in and `GET /api/v4/secrets` for one project,
//! environment and folder, with one import. It can go down, and revoke the tokens it gave.

use std::sync::{Arc, Mutex};

use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) const CLIENT_ID: &str = "identity-client";
pub(crate) const CLIENT_SECRET: &str = "identity-secret";
pub(crate) const PROJECT_ID: &str = "proj-1";
pub(crate) const ENVIRONMENT: &str = "prod";
pub(crate) const SECRET_PATH: &str = "/agents";

#[derive(Default)]
struct Inner {
    /// The tokens that are still good.
    tokens: Vec<String>,
    logins: u32,
    down: bool,
    /// `(name, value)` of the folder itself.
    own: Vec<(String, String)>,
    /// `(name, value)` imported from another folder.
    imported: Vec<(String, String)>,
}

#[derive(Clone)]
pub(crate) struct FakeInfisical {
    pub url: String,
    inner: Arc<Mutex<Inner>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Login {
    client_id: String,
    client_secret: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListQuery {
    project_id: String,
    environment: String,
    secret_path: String,
    #[serde(default)]
    include_imports: String,
}

/// A secret as Infisical lists it. Imported ones carry no timestamps.
fn secret(name: &str, value: &str, hidden: bool, imported: bool) -> Value {
    let mut secret = json!({
        "id": name, "_id": name, "workspace": PROJECT_ID, "environment": ENVIRONMENT,
        "version": 1, "type": "shared", "secretKey": name,
        "secretValue": if hidden { "<hidden-by-infisical>" } else { value },
        "secretComment": "", "secretValueHidden": hidden,
    });
    if !imported {
        secret["createdAt"] = json!("2026-11-01T10:00:00.000Z");
        secret["updatedAt"] = json!("2026-11-02T10:00:00.000Z");
    }
    secret
}

fn problem(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({"statusCode": status.as_u16(), "message": message})),
    )
        .into_response()
}

async fn login(State(fake): State<FakeInfisical>, Form(form): Form<Login>) -> Response {
    if fake.lock().down {
        return problem(StatusCode::SERVICE_UNAVAILABLE, "down for maintenance");
    }
    if form.client_id != CLIENT_ID || form.client_secret != CLIENT_SECRET {
        return problem(StatusCode::UNAUTHORIZED, "Invalid credentials");
    }
    let token = {
        let mut inner = fake.lock();
        inner.logins += 1;
        let token = format!("token-{}", inner.logins);
        inner.tokens.push(token.clone());
        token
    };
    Json(json!({"accessToken": token, "expiresIn": 7200, "accessTokenMaxTTL": 43200, "tokenType": "Bearer"}))
        .into_response()
}

async fn list(
    State(fake): State<FakeInfisical>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let (down, signed_in) = {
        let inner = fake.lock();
        let signed_in = token.is_some_and(|token| inner.tokens.iter().any(|t| t == token));
        (inner.down, signed_in)
    };
    if down {
        return problem(StatusCode::SERVICE_UNAVAILABLE, "down for maintenance");
    }
    if !signed_in {
        return problem(StatusCode::UNAUTHORIZED, "Token expired");
    }
    if query.project_id != PROJECT_ID
        || query.environment != ENVIRONMENT
        || query.secret_path != SECRET_PATH
    {
        return problem(StatusCode::NOT_FOUND, "Folder not found");
    }
    let (own, imported) = {
        let inner = fake.lock();
        (inner.own.clone(), inner.imported.clone())
    };
    let own: Vec<Value> = own
        .iter()
        .map(|(name, value)| secret(name, value, name == "HIDDEN", false))
        .collect();
    let imports = if query.include_imports == "true" {
        json!([{"secretPath": "/shared", "environment": ENVIRONMENT, "folderId": "f1",
                "secrets": imported.iter().map(|(name, value)| secret(name, value, false, true)).collect::<Vec<_>>()}])
    } else {
        json!([])
    };
    Json(json!({"secrets": own, "imports": imports})).into_response()
}

impl FakeInfisical {
    pub(crate) async fn start() -> Self {
        let fake = Self {
            url: String::new(),
            inner: Arc::default(),
        };
        let app = Router::new()
            .route("/api/v1/auth/universal-auth/login", post(login))
            .route("/api/v4/secrets", get(list))
            .with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url: format!("http://{address}"),
            ..fake
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    /// Puts a secret in the folder itself.
    pub(crate) fn set(&self, name: &str, value: &str) {
        let mut inner = self.lock();
        inner.own.retain(|(found, _)| found != name);
        inner.own.push((name.to_owned(), value.to_owned()));
    }

    /// Puts a secret in the imported folder.
    pub(crate) fn set_imported(&self, name: &str, value: &str) {
        let mut inner = self.lock();
        inner.imported.retain(|(found, _)| found != name);
        inner.imported.push((name.to_owned(), value.to_owned()));
    }

    pub(crate) fn set_down(&self, down: bool) {
        self.lock().down = down;
    }

    /// Ends every token given so far, as an expiry would.
    pub(crate) fn revoke_tokens(&self) {
        self.lock().tokens.clear();
    }

    pub(crate) fn logins(&self) -> u32 {
        self.lock().logins
    }

    /// The settings that read this fake's folder.
    pub(crate) fn source(&self) -> Value {
        json!({
            "kind": "infisical",
            "site_url": self.url,
            "project_id": PROJECT_ID,
            "environment": ENVIRONMENT,
            "secret_path": SECRET_PATH,
            "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET,
        })
    }
}
