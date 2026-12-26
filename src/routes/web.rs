//! Serves the built web app next to the API, so one deployment has both.

use std::path::Path;

use axum::{
    extract::Request,
    http::{HeaderValue, Method, header},
    response::{IntoResponse, Response},
};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::errors::{ApiError, AppError};

/// Paths that belong to the API. An unknown one is a JSON 404, never the app's page.
const API_PREFIXES: [&str; 4] = ["/api/", "/docs", "/health", "/openapi.json"];

/// Hashed build output: safe to cache for good, since a new build gets new names.
const ASSETS: &str = "/assets/";

/// Answers what no route matched.
///
/// With a `static_dir`, files are served from it and any other page path gets `index.html`,
/// because the app does its own routing in the browser. Without one, and for API paths,
/// the answer is the usual 404.
pub async fn fallback(static_dir: Option<&Path>, request: Request) -> Response {
    let path = request.uri().path();
    let for_the_api = API_PREFIXES.iter().any(|prefix| path.starts_with(prefix));
    let reads = matches!(*request.method(), Method::GET | Method::HEAD);
    let Some(dir) = static_dir.filter(|_| !for_the_api && reads) else {
        return AppError::from(ApiError::NotFound).into_response();
    };

    // A missing asset is a 404, not the page: a browser handed HTML for a script would
    // fail in a confusing way, and would keep the wrong answer for as long as assets are cached.
    if path.starts_with(ASSETS) {
        let served = ServeDir::new(dir).oneshot(request).await;
        return match served {
            Ok(found) if found.status().is_success() => {
                cached(found.into_response(), "public, max-age=31536000, immutable")
            }
            Ok(_) => AppError::from(ApiError::NotFound).into_response(),
            Err(never) => match never {},
        };
    }
    let pages = ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")));
    match pages.oneshot(request).await {
        // The page names the current assets, so it must not go stale.
        Ok(found) => cached(found.into_response(), "no-cache"),
        Err(never) => match never {},
    }
}

fn cached(mut response: Response, policy: &'static str) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(policy));
    response
}
