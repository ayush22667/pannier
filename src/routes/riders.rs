use axum::{Json, extract::State};
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;

use super::extract::{ApiPath, ValidatedJson};
use crate::{
    auth::AuthUser,
    core::{
        self,
        eta::{Stop, StopKind},
        locations,
        orders::OrderView,
    },
    db::offers::OpenOffer,
    errors::{AppError, ErrorResponse},
    state::AppState,
    types::{LatLng, Money, OfferId, OfferStatus, OrderId, RestaurantId, RiderId},
};

#[derive(Serialize, ToSchema)]
pub struct LocationResponse {
    rider_id: RiderId,
    lat: f64,
    lng: f64,
    #[schema(value_type = String, example = "online")]
    status: &'static str,
    updated_at: DateTime<Utc>,
}

/// Report the rider's position.
///
/// Send one every few seconds. A rider silent for 60 seconds is offline and gets no offers.
/// Extra fields such as `heading` and `speed` are accepted and ignored.
#[utoipa::path(post, path = "/api/riders/{id}/location", tag = "riders", security(("bearer" = [])),
    params(("id" = RiderId, Path)),
    request_body(content = LatLng, example = json!({"lat": 12.9716, "lng": 77.5946})),
    responses(
        (status = 200, description = "Location stored", body = LocationResponse),
        (status = 400, description = "`VALIDATION_FAILED` or `INVALID_JSON`", body = ErrorResponse),
        (status = 403, description = "`FORBIDDEN`: not your own id", body = ErrorResponse),
    ))]
pub async fn report_location(
    State(state): State<AppState>,
    caller: AuthUser,
    ApiPath(id): ApiPath<RiderId>,
    ValidatedJson(at): ValidatedJson<LatLng>,
) -> Result<Json<LocationResponse>, AppError> {
    caller.require_rider(id)?;
    let updated_at = locations::ping(&state, id, at).await?;
    Ok(Json(LocationResponse {
        rider_id: id,
        lat: at.lat,
        lng: at.lng,
        status: "online",
        updated_at,
    }))
}

#[derive(Serialize, ToSchema)]
pub struct StopView {
    order_id: OrderId,
    /// `pickup` or `dropoff`.
    #[schema(value_type = String, example = "pickup")]
    kind: &'static str,
    #[serde(flatten)]
    at: LatLng,
}

impl From<Stop> for StopView {
    fn from(stop: Stop) -> Self {
        Self {
            order_id: stop.order_id,
            kind: match stop.kind {
                StopKind::Pickup => "pickup",
                StopKind::Dropoff => "dropoff",
            },
            at: stop.at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct RiderView {
    id: RiderId,
    /// Orders the rider can carry at once.
    capacity: i32,
    /// Orders the rider carries now.
    active_load: i32,
    /// `online` or `offline`.
    #[schema(value_type = String, example = "online")]
    status: &'static str,
    location: Option<LatLng>,
    last_seen_at: Option<DateTime<Utc>>,
    active_orders: Vec<OrderId>,
    /// Remaining stops, in the order the rider should visit them.
    route: Vec<StopView>,
}

/// The rider's own state: presence, load and route.
#[utoipa::path(get, path = "/api/riders/{id}", operation_id = "get_rider", tag = "riders", security(("bearer" = [])),
    params(("id" = RiderId, Path)),
    responses(
        (status = 200, description = "The rider", body = RiderView),
        (status = 403, description = "`FORBIDDEN`", body = ErrorResponse),
        (status = 404, description = "`RIDER_NOT_FOUND`", body = ErrorResponse),
    ))]
pub async fn get(
    State(state): State<AppState>,
    caller: AuthUser,
    ApiPath(id): ApiPath<RiderId>,
) -> Result<Json<RiderView>, AppError> {
    caller.require_rider(id)?;
    let profile = locations::profile(&state, id).await?;
    Ok(Json(RiderView {
        id,
        capacity: profile.capacity,
        active_load: profile.active_load,
        status: if profile.online { "online" } else { "offline" },
        location: profile.presence.map(|p| p.position),
        last_seen_at: profile.presence.map(|p| p.seen_at),
        active_orders: profile.active_orders,
        route: profile.route.into_iter().map(Into::into).collect(),
    }))
}

#[derive(Serialize, ToSchema)]
pub struct OfferView {
    offer_id: OfferId,
    order_id: OrderId,
    expires_at: DateTime<Utc>,
    /// Straight-line distance from the rider to the pickup, when the offer was made.
    #[schema(example = 420)]
    distance_m: i32,
    pickup: LatLng,
    dropoff: LatLng,
    restaurant_id: RestaurantId,
    total: Money,
}

impl From<OpenOffer> for OfferView {
    fn from(offer: OpenOffer) -> Self {
        Self {
            offer_id: offer.id,
            order_id: offer.order_id,
            expires_at: offer.expires_at,
            distance_m: offer.distance_m,
            pickup: offer.pickup(),
            dropoff: offer.dropoff(),
            restaurant_id: offer.restaurant_id,
            total: offer.total,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct OffersResponse {
    offers: Vec<OfferView>,
}

/// Offers waiting for this rider, oldest first.
///
/// An order is offered to one rider at a time. An offer lapses after 30 seconds and the next
/// rider is asked.
#[utoipa::path(get, path = "/api/riders/{id}/offers", tag = "riders", security(("bearer" = [])),
    params(("id" = RiderId, Path)),
    responses(
        (status = 200, description = "Offers that can still be accepted", body = OffersResponse),
        (status = 403, description = "`FORBIDDEN`", body = ErrorResponse),
    ))]
pub async fn offers(
    State(state): State<AppState>,
    caller: AuthUser,
    ApiPath(id): ApiPath<RiderId>,
) -> Result<Json<OffersResponse>, AppError> {
    caller.require_rider(id)?;
    let offers = core::offers::open_for(&state, id).await?;
    Ok(Json(OffersResponse {
        offers: offers.into_iter().map(Into::into).collect(),
    }))
}

#[derive(Serialize, ToSchema)]
pub struct AcceptResponse {
    offer_id: OfferId,
    order_id: OrderId,
    status: OfferStatus,
    order: OrderView,
}

/// Accept an offer. The order is then assigned to this rider.
///
/// Repeating a successful accept returns 200 again.
#[utoipa::path(post, path = "/api/riders/{id}/offers/{offer_id}/accept", tag = "riders", security(("bearer" = [])),
    params(("id" = RiderId, Path), ("offer_id" = OfferId, Path)),
    responses(
        (status = 200, description = "The rider has the order", body = AcceptResponse),
        (status = 403, description = "`FORBIDDEN`", body = ErrorResponse),
        (status = 404, description = "`OFFER_NOT_FOUND`", body = ErrorResponse),
        (status = 409, description = "`OFFER_NOT_PENDING` (lapsed or withdrawn), `ORDER_NOT_ASSIGNABLE` or `RIDER_AT_CAPACITY`", body = ErrorResponse),
    ))]
pub async fn accept_offer(
    State(state): State<AppState>,
    caller: AuthUser,
    ApiPath((id, offer_id)): ApiPath<(RiderId, OfferId)>,
) -> Result<Json<AcceptResponse>, AppError> {
    caller.require_rider(id)?;
    let order = core::offers::accept(&state, caller, id, offer_id).await?;
    Ok(Json(AcceptResponse {
        offer_id,
        order_id: order.id,
        status: OfferStatus::Accepted,
        order: core::orders::view(&state, order).await?,
    }))
}
