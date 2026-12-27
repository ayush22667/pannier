use axum::{Json, extract::State};
use serde::Serialize;
use utoipa::ToSchema;

use super::extract::ValidatedQuery;
use crate::{
    auth::AuthUser,
    db::accounts,
    errors::{AppError, ErrorResponse},
    state::AppState,
    types::{LatLng, RestaurantId},
};

const MAX_LISTED: u32 = 50;
const MAX_DISTANCE_M: f64 = 10_000.0;

#[derive(Serialize, ToSchema)]
pub struct RestaurantView {
    id: RestaurantId,
    #[schema(example = "Roll House")]
    name: String,
    /// Where riders pick orders up.
    location: LatLng,
    /// Straight-line distance from the point asked about.
    #[schema(example = 850)]
    distance_m: i64,
}

#[derive(Serialize, ToSchema)]
pub struct RestaurantsResponse {
    restaurants: Vec<RestaurantView>,
}

/// The restaurants within 10 km of a place, closest first, at most 50.
#[utoipa::path(get, path = "/api/restaurants", operation_id = "list_restaurants", tag = "orders", security(("bearer" = [])),
    params(("lat" = f64, Query, example = 12.9716), ("lng" = f64, Query, example = 77.5946)),
    responses(
        (status = 200, description = "The restaurants, nearest first", body = RestaurantsResponse),
        (status = 400, description = "`VALIDATION_FAILED`", body = ErrorResponse),
        (status = 401, description = "`UNAUTHENTICATED`, `INVALID_TOKEN` or `TOKEN_EXPIRED`", body = ErrorResponse),
    ))]
pub async fn list(
    State(state): State<AppState>,
    _caller: AuthUser,
    ValidatedQuery(near): ValidatedQuery<LatLng>,
) -> Result<Json<RestaurantsResponse>, AppError> {
    let found = accounts::restaurants_near(
        &mut *state.db.conn().await?,
        near,
        MAX_DISTANCE_M,
        MAX_LISTED,
    )
    .await?;
    Ok(Json(RestaurantsResponse {
        restaurants: found
            .into_iter()
            .filter_map(|restaurant| {
                let location = LatLng::new(restaurant.lat, restaurant.lng);
                let distance_m = near.haversine_m(location);
                #[allow(clippy::cast_possible_truncation)] // at most MAX_DISTANCE_M
                (distance_m <= MAX_DISTANCE_M).then(|| RestaurantView {
                    id: restaurant.id,
                    name: restaurant.name,
                    location,
                    distance_m: distance_m.round() as i64,
                })
            })
            .collect(),
    }))
}
