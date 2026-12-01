use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use utoipa::ToSchema;

/// An RFC 9457 problem document. `code` is a stable, machine-readable reason clients switch on.
#[derive(Debug, Serialize, ToSchema)]
pub struct Problem {
    pub status: u16,
    pub code: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("authentication required")]
    Unauthenticated,
    #[error("forbidden")]
    Forbidden,
    /// Forbidden, with a stable code and a reason for the person.
    #[error("{0}")]
    Refused(&'static str, String),
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    BadRequest(&'static str, String),
    #[error("{0}")]
    Conflict(&'static str, String),
    /// What was asked for is gone for good.
    #[error("{0}")]
    Gone(&'static str, String),
    /// Temporarily unable to act; the client may retry.
    #[error("{0}")]
    Unavailable(&'static str, String),
    /// An unexpected failure. The message is logged, never sent to the client.
    #[error("{0}")]
    Internal(String),
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        Self::internal(error)
    }
}

impl ApiError {
    pub fn internal(error: impl std::fmt::Display) -> Self {
        Self::Internal(error.to_string())
    }

    fn parts(&self) -> (StatusCode, &str, Option<String>) {
        match self {
            Self::Unauthenticated => (StatusCode::UNAUTHORIZED, "authentication_required", None),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden", None),
            Self::Refused(code, detail) => (StatusCode::FORBIDDEN, code, Some(detail.clone())),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found", None),
            Self::BadRequest(code, detail) => (StatusCode::BAD_REQUEST, code, Some(detail.clone())),
            Self::Conflict(code, detail) => (StatusCode::CONFLICT, code, Some(detail.clone())),
            Self::Gone(code, detail) => (StatusCode::GONE, code, Some(detail.clone())),
            Self::Unavailable(code, detail) => {
                (StatusCode::SERVICE_UNAVAILABLE, code, Some(detail.clone()))
            }
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error", None),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Self::Internal(error) = &self {
            tracing::error!(%error, "request failed");
        }
        let (status, code, detail) = self.parts();
        let problem = Problem {
            status: status.as_u16(),
            code: code.to_owned(),
            title: status.canonical_reason().unwrap_or("Error").to_owned(),
            detail,
        };
        let mut response = (status, Json(problem)).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        response
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
