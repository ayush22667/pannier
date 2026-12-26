use std::time::Duration;

use axum::{
    extract::State,
    http::HeaderName,
    response::{
        IntoResponse, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures::StreamExt;

use super::extract::ApiPath;
use crate::{
    auth::TrackAuth,
    core::{
        orders::load_readable,
        tracking::{self, TrackEvent},
    },
    errors::{AppError, ErrorResponse},
    state::AppState,
    types::OrderId,
};

const X_ACCEL_BUFFERING: HeaderName = HeaderName::from_static("x-accel-buffering");

/// Follow an order live, over Server-Sent Events.
///
/// Every event is unnamed, so `EventSource.onmessage` receives it, and its `data` is one JSON
/// object of the shape below. The first event has `type: "snapshot"`. Later ones are `status`,
/// `rider_assigned`, `rider_released`, `location` or `rider_offline`, or another `snapshot` after missed updates.
/// The stream ends after `DELIVERED` or `CANCELLED`. A comment line keeps idle connections open.
///
/// Browsers cannot set headers on `EventSource`; pass the access token as `?token=` instead.
#[utoipa::path(get, path = "/api/orders/{id}/track", tag = "tracking",
    security(("bearer" = []), ("query_token" = [])),
    params(
        ("id" = OrderId, Path),
        ("token" = Option<String>, Query, description = "Access token, when no `Authorization` header can be sent"),
    ),
    responses(
        (status = 200, description = "Event stream", body = TrackEvent, content_type = "text/event-stream",
            example = "data: {\"type\":\"location\",\"order_id\":\"order_0193f1a07c1e7a529d0e3a5a0b6f2c11\",\"status\":\"PICKED_UP\",\"rider_id\":\"rider_0193f1a0000070008000000000000001\",\"location\":{\"lat\":12.9716,\"lng\":77.5946,\"updated_at\":\"2026-01-01T12:00:00Z\"},\"eta_seconds\":540,\"eta_at\":\"2026-01-01T12:09:00Z\",\"eta_source\":\"straight_line\",\"ts\":\"2026-01-01T12:00:00Z\"}\n\n"),
        (status = 401, description = "`UNAUTHENTICATED`, `INVALID_TOKEN` or `TOKEN_EXPIRED`", body = ErrorResponse),
        (status = 404, description = "`ORDER_NOT_FOUND`: no such order, or not yours", body = ErrorResponse),
    ))]
pub async fn track(
    State(state): State<AppState>,
    TrackAuth(caller): TrackAuth,
    ApiPath(id): ApiPath<OrderId>,
) -> Result<impl IntoResponse, AppError> {
    // Subscribe first, then read: a change in between is then delivered, not lost.
    let updates = state.hub.subscribe(state.redis.order_channel(id));
    let order = load_readable(&state, caller, id).await?;
    let events = tracking::follow(state, updates, order).await?;
    Ok((
        [(X_ACCEL_BUFFERING, "no")],
        Sse::new(events.map(|event| Event::default().json_data(event)))
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15))),
    ))
}
