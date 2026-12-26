use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{ConnectInfo, MatchedPath, Request, State},
    http::{HeaderName, HeaderValue},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::{
    auth::bearer,
    errors::{ApiError, AppError},
    settings::{Bucket, RateLimit},
    state::AppState,
};

const X_RATELIMIT_LIMIT: HeaderName = HeaderName::from_static("x-ratelimit-limit");
const X_RATELIMIT_REMAINING: HeaderName = HeaderName::from_static("x-ratelimit-remaining");

/// The bucket a route draws from; `None` for routes that are never limited.
fn classify<'a>(limits: &'a RateLimit, route: &str) -> Option<(&'static str, &'a Bucket)> {
    match route {
        "/openapi.json" | "/api/payments/webhook" => None,
        _ if ["/health", "/docs", "/api/eval/"]
            .iter()
            .any(|prefix| route.starts_with(prefix)) =>
        {
            None
        }
        _ if route.starts_with("/api/auth/") => Some(("auth", &limits.auth)),
        "/api/support/ask" => Some(("support", &limits.support)),
        "/api/riders/{id}/location" => Some(("location", &limits.location)),
        _ => Some(("default", &limits.default)),
    }
}

/// The caller's address: from the header the proxy is known to control, if one is configured,
/// else from the connection. Any other header is the caller's own claim.
fn client_ip(request: &Request, trusted_header: &str) -> Option<IpAddr> {
    let reported = request
        .headers()
        .get_all(trusted_header)
        .iter()
        .next_back()
        .and_then(|value| value.to_str().ok())
        // In a list, the entry nearest to us is the one our proxy added.
        .and_then(|list| list.rsplit(',').next())
        .and_then(|ip| ip.trim().parse().ok());
    reported.or_else(|| {
        let peer = request.extensions().get::<ConnectInfo<SocketAddr>>()?;
        Some(peer.0.ip())
    })
}

/// Token bucket per user, or per client IP before authentication.
///
/// Fails open: losing the limiter must not take the API down with it.
pub async fn enforce(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let limits = &state.settings.rate_limit;
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("", MatchedPath::as_str);
    let Some((class, bucket)) = classify(limits, route).filter(|_| limits.enabled) else {
        return next.run(request).await;
    };
    let user = bearer(request.headers())
        .filter(|_| class != "auth")
        .and_then(|token| state.jwt.verify(token).ok());
    let principal = match user {
        Some(user) => user.id.to_string(),
        None => client_ip(&request, &state.settings.server.client_ip_header)
            .map_or_else(|| "unknown".to_owned(), |ip| ip.to_string()),
    };

    let decision = match state.redis.take_token(class, &principal, *bucket).await {
        Ok(decision) => decision,
        Err(error) => {
            tracing::warn!(?error, "rate limiter unavailable, allowing request");
            return next.run(request).await;
        }
    };
    let mut response = if decision.allowed {
        next.run(request).await
    } else {
        AppError::from(ApiError::RateLimited {
            retry_after_secs: decision.retry_after_ms.div_ceil(1000).max(1),
        })
        .into_response()
    };
    let headers = response.headers_mut();
    headers.insert(X_RATELIMIT_LIMIT, HeaderValue::from(bucket.burst));
    headers.insert(X_RATELIMIT_REMAINING, HeaderValue::from(decision.remaining));
    response
}
