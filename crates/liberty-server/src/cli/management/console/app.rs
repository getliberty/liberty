//! The Console app beside its API: `index.html` for every page, hashed
//! assets cached for good and 404 for anything missing.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::extract::Request;
use axum::middleware::{Next, from_fn};
use axum::response::{Redirect, Response};
use axum::routing::{any, get};
use clap::Args;
use http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS,
};
use http::{HeaderValue, StatusCode};
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};

const ROOT: &str = "/console";

// Components position popups with inline styles; scripts come from the build only.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
    font-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; \
    form-action 'self'; frame-ancestors 'none'";

#[derive(Debug, Args)]
pub(super) struct AppFlags {
    /// Directory of the built Console app (`apps/console/dist`) to serve
    /// under `/console/`. The container image sets it. Default: only the API,
    /// for a proxy that serves the app itself.
    #[arg(long, env = "LIBERTY_CONSOLE_APP")]
    app: Option<PathBuf>,
}

impl AppFlags {
    /// The configured app's routes, or none. An incomplete build is refused.
    pub(super) fn router(&self) -> anyhow::Result<Router> {
        let Some(dir) = &self.app else {
            return Ok(Router::new());
        };
        let index = dir.join("index.html");
        anyhow::ensure!(
            index.is_file(),
            "--app needs a built Console: {} is missing",
            index.display()
        );
        Ok(routes(dir, &index))
    }
}

fn routes(dir: &Path, index: &Path) -> Router {
    let assets = Router::new()
        .fallback_service(ServeDir::new(dir.join("assets")))
        .layer(from_fn(immutable));
    let pages = Router::new()
        .nest("/assets", assets)
        .route("/api/{*path}", any(async || StatusCode::NOT_FOUND))
        .fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)))
        .layer(from_fn(headers))
        .layer(CompressionLayer::new());
    Router::new()
        .route("/", get(async || Redirect::permanent("/console/")))
        .nest_service(ROOT, pages)
}

async fn immutable(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
        response.headers_mut().insert(
            CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    response
}

async fn headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    // Never revalidated: after a rollback the older page would look unmodified.
    headers
        .entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    for (name, value) in [
        (CONTENT_SECURITY_POLICY, POLICY),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}
