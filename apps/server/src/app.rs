use axum::Router;
use axum::extract::{Request, State};
use axum::http::{Method, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

use crate::agents::Supervisor;
use crate::auth::Passkeys;
use crate::auth::setup::SetupGate;
use crate::channels::Channels;
use crate::computers::Computers;
use crate::config::Config;
use crate::connectors::Connectors;
use crate::db::Db;
use crate::error::ApiError;
use crate::openapi::ApiDoc;
use crate::secrets::{Cipher, Secrets};
use crate::triggers::Scheduler;

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub config: Config,
    pub setup: SetupGate,
    /// WebAuthn for the origin, and passkey ceremonies in progress.
    pub passkeys: Passkeys,
    pub cipher: Cipher,
    /// The spaces' secrets for agents, wherever each space keeps them.
    pub secrets: Secrets,
    pub agents: Supervisor,
    pub scheduler: Scheduler,
    pub computers: Computers,
    pub connectors: Connectors,
    pub channels: Channels,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("db", &self.db)
            .finish_non_exhaustive()
    }
}

/// Every `/api` route, with its OpenAPI description. Add new feature routers here.
#[must_use]
pub fn api_router() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .merge(crate::health::router())
        .merge(crate::auth::router())
        .merge(crate::spaces::router())
        .merge(crate::secrets::router())
        .merge(crate::providers::router())
        .merge(crate::agents::router())
        .merge(crate::triggers::router())
        .merge(crate::approvals::router())
        .merge(crate::computers::router())
        .merge(crate::connectors::router())
        .merge(crate::skills::router())
        .merge(crate::memories::router())
        .merge(crate::channels::router())
}

pub fn router(state: AppState) -> Router {
    let (api, _) = api_router().split_for_parts();
    // pi's MCP traffic to connectors: MCP's own protocol, so not part of the OpenAPI document.
    api.merge(crate::connectors::proxy_router())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            reject_cross_origin,
        ))
        .fallback(crate::static_assets::serve)
        .layer(TraceLayer::new_for_http().make_span_with(request_span))
        .with_state(state)
}

/// Refuses state-changing requests a browser sent from another site. Browsers always send
/// `Origin` on such requests; CLIs and scripts send none and authenticate with a bearer token.
async fn reject_cross_origin(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let foreign = request
        .headers()
        .get(header::ORIGIN)
        .filter(|origin| origin.as_bytes() != state.config.origin.as_bytes());
    if !safe && let Some(origin) = foreign {
        // Usually Tuttofare opened at another address than its configured origin, such as
        // `127.0.0.1` for `localhost`: say so rather than a bare 403.
        let origin = String::from_utf8_lossy(origin.as_bytes());
        return ApiError::Refused(
            "foreign_origin",
            format!(
                "This page is open at {origin}, but this server only accepts changes from {} \
                 (TUTTOFARE_ORIGIN). Open Tuttofare there.",
                state.config.origin
            ),
        )
        .into_response();
    }
    next.run(request).await
}

/// Request spans without the query string, and without webhook tokens, which are credentials.
fn request_span(request: &Request) -> tracing::Span {
    let path = request.uri().path();
    let path = if path.starts_with(crate::triggers::HOOKS_PREFIX) {
        "/api/v1/hooks/[redacted]"
    } else {
        path
    };
    tracing::debug_span!("request", method = %request.method(), path)
}
