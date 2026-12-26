use axum::{Json, extract::State, http::HeaderMap};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use validator::Validate;

use super::extract::{RawBody, parse};
use crate::{
    core::payments::{self, ProviderEvent},
    errors::{ApiError, AppError, ErrorResponse},
    state::AppState,
};

#[derive(Deserialize, Validate, ToSchema)]
#[schema(example = json!({
    "id": "evt_1", "type": "payment.succeeded",
    "data": {"order_id": "order_0193f1a07c1e7a529d0e3a5a0b6f2c11", "amount": 240}
}))]
pub struct WebhookRequest {
    /// Provider event id; each id takes effect once.
    #[validate(length(min = 1, max = 255, message = "must be 1 to 255 characters"))]
    id: String,
    /// `payment.succeeded` or `payment.failed`. Other types are acknowledged and ignored.
    #[serde(rename = "type")]
    kind: String,
    /// `{"order_id", "amount"}`. `amount` must equal the order's `total`.
    #[serde(default)]
    #[schema(value_type = Object)]
    data: Value,
}

#[derive(Serialize, ToSchema)]
pub struct WebhookResponse {
    received: bool,
    /// The event id was seen before, and nothing was done. Only when replays are not refused.
    duplicate: bool,
}

/// Payment provider webhook.
///
/// Signed with `X-Signature: t=<unix seconds>,v1=<hex>`, where `v1` is
/// `HMAC-SHA256(secret, "{t}.{raw body}")`. An event sent again is recognised by its `id` and
/// refused with a 409; it is never applied twice.
/// A successful payment moves the order from `PLACED` to `ACCEPTED`.
#[utoipa::path(post, path = "/api/payments/webhook", tag = "payments",
    params(("X-Signature" = String, Header, example = "t=1700000000,v1=5257a869e7ec…")),
    request_body = WebhookRequest,
    responses(
        (status = 200, description = "Event accepted", body = WebhookResponse),
        (status = 400, description = "`INVALID_JSON` or `VALIDATION_FAILED`", body = ErrorResponse),
        (status = 401, description = "`WEBHOOK_SIGNATURE_HEADER_INVALID` (missing or unreadable) or `WEBHOOK_SIGNATURE_INVALID`", body = ErrorResponse),
        (status = 404, description = "`ORDER_NOT_FOUND`", body = ErrorResponse),
        (status = 409, description = "`WEBHOOK_EVENT_REPLAYED`: this event id was already applied", body = ErrorResponse),
        (status = 422, description = "`PAYMENT_AMOUNT_MISMATCH`", body = ErrorResponse),
    ))]
pub async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawBody(body): RawBody,
) -> Result<Json<WebhookResponse>, AppError> {
    let signature = headers
        .get("x-signature")
        .and_then(|value| value.to_str().ok());
    payments::authenticate(&state, signature, &body)?;
    let request: WebhookRequest = parse(&body)?;
    let duplicate = payments::handle_event(
        &state,
        ProviderEvent {
            id: request.id,
            kind: request.kind,
            data: request.data,
        },
    )
    .await?;
    // Nothing was applied twice either way; this decides only what the sender is told.
    if duplicate && state.settings.payments.reject_replays {
        return Err(ApiError::WebhookEventReplayed.into());
    }
    Ok(Json(WebhookResponse {
        received: true,
        duplicate,
    }))
}
