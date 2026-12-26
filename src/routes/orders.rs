use axum::{
    Json,
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
};
use chrono::Utc;
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use validator::Validate;

use super::extract::{ApiPath, ValidatedJson};
use crate::{
    auth::AuthUser,
    core::{
        orders::{self, OrderView, PlaceOrder},
        routing::RoadPath,
        tracking::Live,
    },
    db::orders::Item,
    errors::{ApiError, AppError, ErrorResponse},
    state::AppState,
    types::{LatLng, Money, OrderId, OrderStatus, RestaurantId, Role},
};

/// Send `items`, a `total`, or both. A `total` is taken as sent, since it may include fees the
/// items do not show; without one it is the sum of the items, which must then all have a
/// price. Nothing is filled in for a missing field. Unknown fields are ignored.
#[derive(Deserialize, Validate, ToSchema)]
#[serde(from = "RawCreateOrder")]
#[schema(example = json!({
    "restaurant_id": "restaurant_0193f1a07c1e7a529d0e3a5a0b6f2c14",
    "items": [{"name": "Paneer Roll", "qty": 2, "price": 120}],
    "dropoff": {"lat": 12.98, "lng": 77.60}
}))]
// `dropoff` stays an `Option` so that its absence is reported as a field error, not as bad JSON.
pub struct CreateOrderRequest {
    restaurant_id: RestaurantId,
    #[validate(nested, length(max = 100, message = "must have at most 100 items"))]
    #[schema(required = false)]
    items: Vec<ItemRequest>,
    /// Required. Also accepted as `delivery_location`, `delivery`, `drop_location` or
    /// `location`.
    #[validate(nested)]
    #[schema(required = true)]
    dropoff: Option<LatLng>,
    /// Also accepted as `amount`.
    total: Option<Money>,
}

// `Serialize` because the validator records the offending list in its error.
#[derive(Serialize, Deserialize, Validate, ToSchema)]
#[serde(from = "RawItem")]
pub struct ItemRequest {
    /// Required. Also accepted as `item`, `item_id` or `id`.
    #[validate(
        required(message = "is required"),
        length(max = 200, message = "must be at most 200 characters")
    )]
    #[schema(value_type = String, required = true, example = "Paneer Roll")]
    name: Option<String>,
    /// Required. Also accepted as `quantity`.
    #[validate(
        required(message = "is required"),
        range(min = 1, max = 100, message = "must be between 1 and 100")
    )]
    #[schema(value_type = i64, required = true, example = 2)]
    qty: Option<i64>,
    /// Unit price; also accepted as `unit_price`. Required unless the order has a `total`.
    price: Option<Money>,
}

// The accepted spellings are separate fields rather than serde aliases: a body may well carry
// both `id` and `name`, which aliases reject as a duplicate field.
#[derive(Deserialize)]
struct RawCreateOrder {
    #[serde(alias = "restaurantId")]
    restaurant_id: RestaurantId,
    items: Option<Vec<ItemRequest>>,
    #[serde(default, deserialize_with = "coordinates")]
    dropoff: Option<LatLng>,
    #[serde(default, deserialize_with = "coordinates")]
    delivery_location: Option<LatLng>,
    #[serde(default, deserialize_with = "coordinates")]
    delivery: Option<LatLng>,
    #[serde(default, deserialize_with = "coordinates")]
    drop_location: Option<LatLng>,
    #[serde(default, deserialize_with = "coordinates")]
    location: Option<LatLng>,
    total: Option<Money>,
    amount: Option<Money>,
}

impl From<RawCreateOrder> for CreateOrderRequest {
    fn from(raw: RawCreateOrder) -> Self {
        Self {
            restaurant_id: raw.restaurant_id,
            items: raw.items.unwrap_or_default(),
            dropoff: raw
                .dropoff
                .or(raw.delivery_location)
                .or(raw.delivery)
                .or(raw.drop_location)
                .or(raw.location),
            total: raw.total.or(raw.amount),
        }
    }
}

#[derive(Deserialize)]
struct RawItem {
    #[serde(default, deserialize_with = "label")]
    name: Option<String>,
    #[serde(default, deserialize_with = "label")]
    item: Option<String>,
    #[serde(default, deserialize_with = "label")]
    item_id: Option<String>,
    #[serde(default, deserialize_with = "label")]
    id: Option<String>,
    qty: Option<i64>,
    quantity: Option<i64>,
    price: Option<Money>,
    unit_price: Option<Money>,
}

impl From<RawItem> for ItemRequest {
    fn from(raw: RawItem) -> Self {
        Self {
            name: raw.name.or(raw.item).or(raw.item_id).or(raw.id),
            qty: raw.qty.or(raw.quantity),
            price: raw.price.or(raw.unit_price),
        }
    }
}

/// A place given as coordinates. Anything else under these names, such as a street address as
/// text, is passed over: another of the accepted names may still carry the coordinates.
fn coordinates<'de, D: Deserializer<'de>>(d: D) -> Result<Option<LatLng>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    let names_a_point = ["lat", "latitude", "lng", "lon", "long", "longitude"]
        .iter()
        .any(|key| value.get(key).is_some());
    if !names_a_point {
        return Ok(None);
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// Item ids may be numbers.
fn label<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Label {
        Text(String),
        Number(serde_json::Number),
    }
    Ok(Option::<Label>::deserialize(d)?.map(|label| match label {
        Label::Text(text) => text,
        Label::Number(number) => number.to_string(),
    }))
}

const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");
const IDEMPOTENT_REPLAYED: HeaderName = HeaderName::from_static("idempotent-replayed");

fn idempotency_key(headers: &HeaderMap) -> Result<String, ApiError> {
    let value = headers
        .get(IDEMPOTENCY_KEY)
        .ok_or_else(|| ApiError::field("Idempotency-Key", "is required"))?;
    match value.to_str() {
        Ok(key) if (1..=255).contains(&key.len()) => Ok(key.to_owned()),
        _ => Err(ApiError::field(
            "Idempotency-Key",
            "must be 1 to 255 ASCII characters",
        )),
    }
}

/// Place an order.
///
/// Retrying with the same `Idempotency-Key` and the same request returns the first order, with
/// status 201 and the header `Idempotent-Replayed: true`. Pay it through the payment webhook.
#[utoipa::path(post, path = "/api/orders", tag = "orders", security(("bearer" = [])),
    params(("Idempotency-Key" = String, Header, description = "1 to 255 ASCII characters")),
    request_body = CreateOrderRequest,
    responses(
        (status = 201, description = "Order placed", body = OrderView, headers(("Idempotent-Replayed" = String, description = "`true` on a replay"))),
        (status = 400, description = "`VALIDATION_FAILED` (also for a missing `Idempotency-Key`) or `INVALID_JSON`", body = ErrorResponse),
        (status = 403, description = "`FORBIDDEN`: only customers place orders", body = ErrorResponse),
        (status = 404, description = "`RESTAURANT_NOT_FOUND`", body = ErrorResponse),
        (status = 422, description = "`IDEMPOTENCY_KEY_REUSED`", body = ErrorResponse),
    ))]
pub async fn create(
    State(state): State<AppState>,
    caller: AuthUser,
    headers: HeaderMap,
    ValidatedJson(request): ValidatedJson<CreateOrderRequest>,
) -> Result<(StatusCode, HeaderMap, Json<OrderView>), AppError> {
    caller.require(Role::Customer)?;
    let dropoff = request
        .dropoff
        .ok_or_else(|| ApiError::field("dropoff", "is required, as {\"lat\", \"lng\"}"))?;
    let items = request
        .items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            // Both were validated as present and in range; this only changes their type.
            let missing =
                |field: &str| ApiError::field(&format!("items[{index}].{field}"), "is required");
            Ok(Item {
                name: item.name.ok_or_else(|| missing("name"))?,
                qty: item
                    .qty
                    .and_then(|qty| u32::try_from(qty).ok())
                    .ok_or_else(|| missing("qty"))?,
                price: item.price,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let placed = orders::place(
        &state,
        caller,
        PlaceOrder {
            restaurant_id: request.restaurant_id,
            items,
            total: request.total,
            dropoff,
            idempotency_key: idempotency_key(&headers)?,
        },
    )
    .await?;
    let mut headers = HeaderMap::new();
    if placed.replayed {
        headers.insert(IDEMPOTENT_REPLAYED, HeaderValue::from_static("true"));
    }
    let view = orders::view(&state, placed.order).await?;
    Ok((StatusCode::CREATED, headers, Json(view)))
}

/// Read an order.
///
/// Visible to its customer, its restaurant, its rider, and a rider holding an open offer for it.
#[utoipa::path(get, path = "/api/orders/{id}", operation_id = "get_order", tag = "orders", security(("bearer" = [])),
    params(("id" = OrderId, Path)),
    responses(
        (status = 200, description = "The order, with a fresh ETA", body = OrderView),
        (status = 404, description = "`ORDER_NOT_FOUND`: no such order, or not yours", body = ErrorResponse),
    ))]
pub async fn get(
    State(state): State<AppState>,
    caller: AuthUser,
    ApiPath(id): ApiPath<OrderId>,
) -> Result<Json<OrderView>, AppError> {
    let order = orders::load_readable(&state, caller, id).await?;
    Ok(Json(orders::view(&state, order).await?))
}

#[derive(Deserialize, Validate, ToSchema)]
#[schema(example = json!({"status": "READY"}))]
pub struct ChangeStatusRequest {
    status: OrderStatus,
    /// Kept with a cancellation.
    #[validate(length(max = 500, message = "must be at most 500 characters"))]
    reason: Option<String>,
}

/// Move an order through its lifecycle.
///
/// `PLACED → ACCEPTED → READY → PICKED_UP → DELIVERED`, and `CANCELLED` from any status before
/// pickup. The restaurant sets `ACCEPTED` (once paid) and `READY`; the assigned rider sets
/// `PICKED_UP` and `DELIVERED`; the customer or restaurant may cancel before `READY`.
/// `READY` queues the order for dispatch.
///
/// Setting the status an order already has is refused like any other move the lifecycle does
/// not have: a 409 whose `details` show `from` equal to `to`. The one exception is `ACCEPTED`
/// from the restaurant after the payment already accepted the order, which returns 200.
#[utoipa::path(post, path = "/api/orders/{id}/status", tag = "orders", security(("bearer" = [])),
    params(("id" = OrderId, Path)),
    request_body = ChangeStatusRequest,
    responses(
        (status = 200, description = "The order in its new status", body = OrderView),
        (status = 400, description = "`VALIDATION_FAILED` or `INVALID_JSON`", body = ErrorResponse),
        (status = 403, description = "`FORBIDDEN`: not your move", body = ErrorResponse),
        (status = 404, description = "`ORDER_NOT_FOUND`: no such order, or not yours", body = ErrorResponse),
        (status = 409, description = "`ORDER_INVALID_TRANSITION`, `ORDER_PAYMENT_REQUIRED` or `ORDER_NO_RIDER_ASSIGNED`", body = ErrorResponse),
    ))]
pub async fn change_status(
    State(state): State<AppState>,
    caller: AuthUser,
    ApiPath(id): ApiPath<OrderId>,
    ValidatedJson(request): ValidatedJson<ChangeStatusRequest>,
) -> Result<Json<OrderView>, AppError> {
    let reason = request.reason.as_deref();
    let order = orders::change_status(&state, caller, id, request.status, reason).await?;
    Ok(Json(orders::view(&state, order).await?))
}

/// How many orders a listing returns at most.
const MAX_LISTED: u32 = 30;

#[derive(Serialize, ToSchema)]
pub struct OrdersResponse {
    orders: Vec<OrderView>,
}

/// The caller's own orders: unfinished ones first, then newest first, at most 30.
///
/// A customer sees the orders they placed, a restaurant the ones it cooks, a rider the ones
/// assigned to them.
#[utoipa::path(get, path = "/api/orders", operation_id = "list_orders", tag = "orders", security(("bearer" = [])),
    responses(
        (status = 200, description = "The orders", body = OrdersResponse),
        (status = 401, description = "`UNAUTHENTICATED`, `INVALID_TOKEN` or `TOKEN_EXPIRED`", body = ErrorResponse),
    ))]
pub async fn list(
    State(state): State<AppState>,
    caller: AuthUser,
) -> Result<Json<OrdersResponse>, AppError> {
    let found = crate::db::orders::recent_for(
        &mut *state.db.conn().await?,
        caller.role,
        caller.id,
        MAX_LISTED,
    )
    .await?;
    let views =
        futures::future::join_all(found.into_iter().map(|order| orders::view(&state, order)));
    let orders = views.await.into_iter().collect::<Result<Vec<_>, _>>()?;
    Ok(Json(OrdersResponse { orders }))
}

/// The line an order's delivery still has to follow, for drawing on a map.
///
/// From the rider through every stop before this order's door, or from the restaurant to the
/// door while no rider is assigned. With a routing engine configured the line follows the
/// roads (`source: "road"`); otherwise it joins the stops directly (`"straight_line"`).
/// `points` is empty once the order is delivered or cancelled.
///
/// The line is worked out for the rider's position at the time of the call. Ask again when
/// the order's status or rider changes, not on every position update.
#[utoipa::path(get, path = "/api/orders/{id}/route", tag = "tracking", security(("bearer" = [])),
    params(("id" = OrderId, Path)),
    responses(
        (status = 200, description = "The line still to be driven", body = RoadPath),
        (status = 404, description = "`ORDER_NOT_FOUND`: no such order, or not yours", body = ErrorResponse),
    ))]
pub async fn route(
    State(state): State<AppState>,
    caller: AuthUser,
    ApiPath(id): ApiPath<OrderId>,
) -> Result<Json<RoadPath>, AppError> {
    let order = orders::load_readable(&state, caller, id).await?;
    let live = Live::load(&state, &order).await?;
    Ok(Json(live.path_ahead(&state, &order, Utc::now()).await))
}
