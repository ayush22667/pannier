use std::{any::Any, time::Instant};

use axum::{
    extract::{MatchedPath, Request, State},
    http::{HeaderName, HeaderValue},
    middleware::Next,
    response::{IntoResponse, Response},
};
use tracing::Instrument;

use crate::{
    errors::{ApiError, AppError, REQUEST_ID},
    state::AppState,
};

const X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");
/// Longer ids are replaced: the id is echoed to the caller and written to every log line.
const MAX_REQUEST_ID_LEN: usize = 128;

/// Request id, span and one log line per request. Never logs bodies, tokens or query strings.
pub async fn observe(mut request: Request, next: Next) -> Response {
    let incoming = request.headers().get(&X_REQUEST_ID);
    let id = match incoming.and_then(|value| value.to_str().ok()) {
        Some(id) if (1..=MAX_REQUEST_ID_LEN).contains(&id.len()) => id.to_owned(),
        _ => uuid::Uuid::now_v7().to_string(),
    };
    // Checked above or generated here, so it is always a valid header value.
    let header = HeaderValue::from_str(&id).unwrap_or_else(|_| HeaderValue::from_static(""));
    request.headers_mut().insert(X_REQUEST_ID, header.clone());

    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", MatchedPath::as_str);
    let span = tracing::info_span!("request", method = %request.method(), route, request_id = %id);
    let started = Instant::now();
    let mut response = REQUEST_ID
        .scope(id, next.run(request))
        .instrument(span.clone())
        .await;

    span.in_scope(|| {
        tracing::info!(
            status = response.status().as_u16(),
            latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "handled"
        );
    });
    response.headers_mut().insert(X_REQUEST_ID, header);
    response
}

/// Bounds every route except the SSE stream.
pub async fn timeout(State(state): State<AppState>, request: Request, next: Next) -> Response {
    tokio::time::timeout(state.settings.request_timeout(), next.run(request))
        .await
        .unwrap_or_else(|_| AppError::from(ApiError::RequestTimeout).into_response())
}

pub fn on_panic(panic: Box<dyn Any + Send>) -> Response {
    let message = panic
        .downcast_ref::<&str>()
        .map(ToString::to_string)
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_default();
    tracing::error!(message, "handler panicked");
    let error = ApiError::Internal;
    (error.status(), axum::Json(error.body())).into_response()
}
