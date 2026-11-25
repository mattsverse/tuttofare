//! The endpoint agents reach connectors through: `/api/v1/mcp/{id}`.
//!
//! pi connects here as if it were the MCP server, with the token from [`super::TOKEN_ENV_VAR`].
//! Each request is forwarded to the connector's URL with the connector's credentials, and the
//! answer (JSON or a stream of server-sent events) is streamed back. An OAuth access token the
//! server refuses is refreshed and the request sent once more.
//!
//! This is not part of the public API: it carries MCP's own protocol, for pi only, so it is
//! routed outside the OpenAPI document.

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;

use super::{AuthError, AuthKind, get, rows_for_agent};
use crate::app::AppState;
use crate::error::ApiError;

pub(super) const PREFIX: &str = "/api/v1/mcp/";
/// The largest request pi may send. MCP requests are JSON-RPC messages, normally small.
const MAX_REQUEST: usize = 8 * 1024 * 1024;
/// Request headers passed on to the server, besides the credentials Tuttofare adds.
const FORWARDED_REQUEST: &[&str] = &[
    "accept",
    "content-type",
    "mcp-session-id",
    "mcp-protocol-version",
    "last-event-id",
];
/// Response headers passed back to pi.
const FORWARDED_RESPONSE: &[&str] = &[
    "content-type",
    "cache-control",
    "mcp-session-id",
    "mcp-protocol-version",
];

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/mcp/{id}", any(forward))
}

async fn forward(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    match proxy(&state, &id, request).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

async fn proxy(state: &AppState, id: &str, request: Request) -> Result<Response, ApiError> {
    let connectors = &state.connectors;
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(ApiError::Unauthenticated)?;
    let agent_id = connectors
        .agent_for_token(token)
        .ok_or(ApiError::Unauthenticated)?;
    // Only a connector the agent uses; its owner owns the agent too.
    let uses = rows_for_agent(&state.db, &agent_id)
        .await?
        .iter()
        .any(|row| row.id == id);
    let row = get(&state.db, id)
        .await?
        .filter(|_| uses)
        .ok_or(ApiError::NotFound)?;

    let method = request.method().clone();
    if ![Method::GET, Method::POST, Method::DELETE].contains(&method) {
        return Ok(StatusCode::METHOD_NOT_ALLOWED.into_response());
    }
    let headers = request.headers().clone();
    let body = axum::body::to_bytes(request.into_body(), MAX_REQUEST)
        .await
        .map_err(|error| {
            ApiError::BadRequest(
                "request_too_large",
                format!("Could not read the request: {error}"),
            )
        })?;

    for attempt in 0..2 {
        let credentials = connectors
            .auth_headers(&row, attempt > 0)
            .await
            .map_err(|error| match error {
                AuthError::SignInRequired(message) => {
                    ApiError::Unavailable("connector_sign_in_required", message)
                }
                AuthError::Failed(message) => {
                    ApiError::Unavailable("connector_auth_failed", message)
                }
            })?;
        let mut upstream = connectors
            .inner
            .http
            .request(method.clone(), &row.url)
            .body(body.clone());
        for name in FORWARDED_REQUEST {
            for value in headers.get_all(*name) {
                upstream = upstream.header(*name, value);
            }
        }
        for (name, value) in &credentials {
            upstream = upstream.header(name, value);
        }
        let response = upstream.send().await.map_err(|error| {
            tracing::debug!(connector = %row.id, %error, "connector unreachable");
            ApiError::Unavailable(
                "connector_unreachable",
                format!("Could not reach {}.", row.name),
            )
        })?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            if attempt == 0 && row.auth_kind() == AuthKind::OAuth {
                continue;
            }
            connectors.mark_refused(&row).await;
        }
        return Ok(stream_back(response));
    }
    Err(ApiError::Unavailable(
        "connector_unauthorized",
        format!("{} refused the sign-in.", row.name),
    ))
}

fn stream_back(response: reqwest::Response) -> Response {
    let mut headers = HeaderMap::new();
    for name in FORWARDED_RESPONSE {
        for value in response.headers().get_all(*name) {
            headers.append(*name, value.clone());
        }
    }
    let status = response.status();
    let mut out = Response::new(Body::from_stream(response.bytes_stream()));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    out
}
