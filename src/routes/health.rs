use axum::{Json, extract::State};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{
    errors::{ApiError, AppError, ErrorResponse},
    state::AppState,
};

#[derive(Serialize, ToSchema)]
pub struct Health {
    #[schema(value_type = String, example = "ok")]
    status: &'static str,
}

const OK: Json<Health> = Json(Health { status: "ok" });

/// Liveness: the process answers.
#[utoipa::path(get, path = "/health", tag = "health", responses((status = 200, description = "The process is up", body = Health)))]
pub async fn live() -> Json<Health> {
    OK
}

/// Readiness: Postgres and Redis answer.
#[utoipa::path(get, path = "/health/ready", tag = "health", responses(
    (status = 200, description = "Ready for traffic", body = Health),
    (status = 503, description = "Postgres or Redis cannot be reached", body = ErrorResponse),
))]
pub async fn ready(State(state): State<AppState>) -> Result<Json<Health>, AppError> {
    let (db, redis) = tokio::join!(state.db.ping(), state.redis.ping());
    for check in [db, redis] {
        check.map_err(|report| report.change_context(ApiError::ServiceUnavailable))?;
    }
    Ok(OK)
}
