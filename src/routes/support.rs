use axum::{Json, extract::State};
use serde::Deserialize;
use utoipa::ToSchema;
use validator::Validate;

use super::extract::ValidatedJson;
use crate::{
    auth::AuthUser,
    core::support::{self, SupportAnswer},
    errors::{ApiError, AppError, ErrorResponse},
    state::AppState,
};

#[derive(Deserialize, Validate, ToSchema)]
#[schema(example = json!({
    "question": "Where is my order?", "order_id": "order_0193f1a07c1e7a529d0e3a5a0b6f2c11"
}))]
pub struct AskRequest {
    /// Also accepted as `message`, `query` or `text`.
    #[serde(alias = "message", alias = "query", alias = "text")]
    #[validate(length(min = 1, max = 1000, message = "must be 1 to 1000 characters"))]
    question: String,
    /// Defaults to the caller's most recent unfinished order.
    #[serde(alias = "orderId")]
    order_id: Option<String>,
}

/// Ask support about an order.
///
/// `answer` always contains the order's real status token. `status`, `delay`, `eta_seconds` and
/// `facts` come from live data. The model only works out what is being asked (`source: "llm"`);
/// keywords do when it is not available (`source: "fallback"`). It never writes the answer.
#[utoipa::path(post, path = "/api/support/ask", tag = "support", security(("bearer" = [])),
    request_body = AskRequest,
    responses(
        (status = 200, description = "The answer, and the facts it rests on", body = SupportAnswer),
        (status = 400, description = "`VALIDATION_FAILED` or `INVALID_JSON`", body = ErrorResponse),
        (status = 404, description = "`ORDER_NOT_FOUND`: no such order, or not yours", body = ErrorResponse),
        (status = 429, description = "`RATE_LIMITED`", body = ErrorResponse),
    ))]
pub async fn ask(
    State(state): State<AppState>,
    caller: AuthUser,
    ValidatedJson(request): ValidatedJson<AskRequest>,
) -> Result<Json<SupportAnswer>, AppError> {
    let order_id = request
        .order_id
        .map(|id| id.parse().map_err(|_| ApiError::OrderNotFound))
        .transpose()?;
    let answer = support::ask(&state, caller, &request.question, order_id).await?;
    Ok(Json(answer))
}
