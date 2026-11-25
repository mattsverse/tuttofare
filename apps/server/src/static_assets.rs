use self::embedded::Frontend;
use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

#[expect(
    clippy::same_name_method,
    reason = "rust-embed's derive adds inherent methods named like its trait's"
)]
mod embedded {
    use rust_embed::Embed;

    /// The built web app. Release builds embed `apps/web/dist`; debug builds read it from disk,
    /// and in development the Vite server serves the app instead.
    #[derive(Embed)]
    #[folder = "../web/dist"]
    #[allow_missing = true]
    pub(super) struct Frontend;
}

/// Serves a file of the web app, or `index.html` for client-side routes.
pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(file) = (!path.is_empty()).then(|| Frontend::get(path)).flatten() {
        // Vite fingerprints everything under `assets/`, so those never change.
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return file_response(file, cache);
    }
    Frontend::get("index.html").map_or_else(
        || {
            (
                StatusCode::NOT_FOUND,
                "The web app is not built. Run `just build` or use `just dev`.",
            )
                .into_response()
        },
        |file| file_response(file, "no-cache"),
    )
}

#[expect(
    clippy::expect_used,
    reason = "every header value here is valid, so the builder cannot fail"
)]
fn file_response(file: rust_embed::EmbeddedFile, cache: &'static str) -> Response {
    let mime = file.metadata.mimetype();
    Response::builder()
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_str(mime)
                .unwrap_or(HeaderValue::from_static("application/octet-stream")),
        )
        .header(header::CACHE_CONTROL, cache)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(file.data.into_owned()))
        .expect("static response builds")
}
