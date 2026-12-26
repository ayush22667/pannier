use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use validator::Validate;

use super::extract::{RawBody, parse};
use crate::{
    core::eval::{self, Actor, ActorRequest},
    errors::{AppError, ErrorResponse},
    state::AppState,
    types::LatLng,
};

#[derive(Deserialize, Validate, ToSchema)]
#[schema(example = json!({
    "riders": 100, "restaurants": 10, "customers": 50,
    "near": {"lat": 12.9716, "lng": 77.5946}, "rider_capacity": 2
}))]
pub struct EvalActorsRequest {
    #[validate(range(max = 1000, message = "must be at most 1000"))]
    riders: usize,
    #[validate(range(max = 1000, message = "must be at most 1000"))]
    restaurants: usize,
    #[validate(range(max = 1000, message = "must be at most 1000"))]
    customers: usize,
    /// Actors are scattered around this point.
    #[validate(nested)]
    near: LatLng,
    /// Orders a rider can carry at once.
    #[validate(range(min = 1, max = 1000, message = "must be between 1 and 1000"))]
    rider_capacity: i32,
}

#[derive(Serialize, ToSchema)]
pub struct EvalRider {
    #[schema(example = "rider_0193f1a07c1e7a529d0e3a5a0b6f2c15")]
    id: String,
    token: String,
    capacity: i32,
}

#[derive(Serialize, ToSchema)]
pub struct EvalActor {
    /// Prefixed with the actor's role.
    id: String,
    token: String,
}

impl From<Actor> for EvalActor {
    fn from(Actor { id, token }: Actor) -> Self {
        Self { id, token }
    }
}

#[derive(Serialize, ToSchema)]
pub struct EvalActorsResponse {
    riders: Vec<EvalRider>,
    restaurants: Vec<EvalActor>,
    customers: Vec<EvalActor>,
}

/// Create ready-to-use test actors. Riders start online near the given point.
#[utoipa::path(post, path = "/api/eval/actors", tag = "eval", request_body = EvalActorsRequest, responses(
    (status = 200, description = "The accounts, with a token each", body = EvalActorsResponse),
    (status = 400, description = "`VALIDATION_FAILED` or `INVALID_JSON`", body = ErrorResponse),
))]
pub async fn create_actors(
    State(state): State<AppState>,
    RawBody(body): RawBody,
) -> Result<Json<EvalActorsResponse>, AppError> {
    let request: EvalActorsRequest = parse(&body)?;
    let capacity = request.rider_capacity;
    let actors = eval::create_actors(
        &state,
        &ActorRequest {
            riders: request.riders,
            restaurants: request.restaurants,
            customers: request.customers,
            near: request.near,
            rider_capacity: capacity,
        },
    )
    .await?;
    Ok(Json(EvalActorsResponse {
        riders: actors
            .riders
            .into_iter()
            .map(|Actor { id, token }| EvalRider {
                id,
                token,
                capacity,
            })
            .collect(),
        restaurants: actors.restaurants.into_iter().map(Into::into).collect(),
        customers: actors.customers.into_iter().map(Into::into).collect(),
    }))
}
