use chrono::{DateTime, TimeDelta, Utc};
use diesel_async::AsyncConnection;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use super::{
    routing::{self, EtaSource},
    state_machine::{self, Actor, Transition},
    surge,
    tracking::Live,
};
use crate::{
    auth::AuthUser,
    db::{
        accounts, offers,
        orders::{self, EventKind, Item, Items, NewOrder, Order},
    },
    errors::{ApiError, AppError, AppResult},
    state::AppState,
    types::{
        CustomerId, DelayReason, LatLng, Money, OrderId, OrderStatus, PaymentStatus, RestaurantId,
        RiderId, Role,
    },
};

pub struct PlaceOrder {
    pub restaurant_id: RestaurantId,
    pub items: Vec<Item>,
    pub total: Option<Money>,
    pub dropoff: LatLng,
    pub idempotency_key: String,
}

pub struct Placed {
    pub order: Order,
    pub replayed: bool,
}

/// Creates an order, or returns the one this idempotency key already created.
pub async fn place(state: &AppState, customer: AuthUser, request: PlaceOrder) -> AppResult<Placed> {
    let settings = &state.settings;
    let (items, total) = price(request.items, request.total)?;
    let items = Items(items);
    let dropoff = request.dropoff;

    // Bound to a statement, so the connection is back in the pool before the routing engine,
    // which may take a while, is asked.
    let pickup = accounts::restaurant_location(&mut *state.db.conn().await?, request.restaurant_id)
        .await?
        .ok_or(ApiError::RestaurantNotFound)?;
    let ride = Box::pin(routing::drive(state, &[pickup, dropoff])).await;
    let eta = &settings.eta;
    let promised_secs = f64::from(eta.prep_secs + eta.pickup_dwell_secs) + ride.seconds();

    // Hashes what the request means rather than its bytes, so a retry with reordered keys
    // or `120.0` for `120` is still the same request.
    let normalized = json!([request.restaurant_id, items, dropoff, total]);
    let request_hash = Sha256::digest(normalized.to_string());

    let placed = state
        .db
        .conn()
        .await?
        .transaction(async |conn| {
            #[allow(clippy::cast_possible_truncation)]
            let promised_at = Utc::now() + TimeDelta::seconds(promised_secs.ceil() as i64);

            let created = orders::insert(
                conn,
                &NewOrder {
                    id: OrderId::new(),
                    customer_id: customer.id.into(),
                    restaurant_id: request.restaurant_id,
                    status: OrderStatus::Placed,
                    payment_status: PaymentStatus::Unpaid,
                    items: &items,
                    total_cents: total,
                    currency: &settings.orders.currency,
                    pickup_lat: pickup.lat,
                    pickup_lng: pickup.lng,
                    dropoff_lat: dropoff.lat,
                    dropoff_lng: dropoff.lng,
                    pickup_cell: &surge::cell(pickup, settings.surge.cell_deg),
                    idempotency_key: &request.idempotency_key,
                    request_hash: &request_hash,
                    promised_at,
                },
            )
            .await?;

            let placed = match created {
                Some(order) => {
                    let actor = Actor::User(customer).event();
                    orders::insert_event(conn, order.id, EventKind::OrderPlaced, actor, json!({}))
                        .await?;
                    Placed {
                        order,
                        replayed: false,
                    }
                }
                None => {
                    let key = &request.idempotency_key;
                    let order = orders::by_idempotency_key(conn, customer.id.into(), key).await?;
                    if order.request_hash.as_deref() != Some(request_hash.as_slice()) {
                        return Err(ApiError::IdempotencyKeyReused.into());
                    }
                    Placed {
                        order,
                        replayed: true,
                    }
                }
            };
            Ok::<_, AppError>(placed)
        })
        .await
        .map_err(AppError::into_report)?;
    Ok(placed)
}

/// Settles item prices and the total.
///
/// A total sent along is taken as given: it may include a delivery fee, a tax or a discount
/// that the items do not show. Without one it is the sum of the items, each of which must
/// then have a price: none is assumed.
fn price(items: Vec<Item>, total: Option<Money>) -> Result<(Vec<Item>, Money), ApiError> {
    if let Some(total) = total {
        return Ok((items, total));
    }
    if items.is_empty() {
        return Err(ApiError::field("items", "send items, a total, or both"));
    }
    let mut sum = Money::from_cents(0);
    for (index, item) in items.iter().enumerate() {
        let unit = item.price.ok_or_else(|| {
            ApiError::field(
                &format!("items[{index}].price"),
                "is required when the order has no total",
            )
        })?;
        sum = unit
            .checked_mul(item.qty)
            .and_then(|line| sum.checked_add(line))
            .ok_or_else(|| ApiError::field("items", "the total is too large"))?;
    }
    Ok((items, sum))
}

/// Loads an order the caller is allowed to see. Anyone else's is reported as not found, so that
/// nobody learns it exists.
pub async fn load_readable(state: &AppState, caller: AuthUser, id: OrderId) -> AppResult<Order> {
    let order = orders::by_id(&mut *state.db.conn().await?, id)
        .await?
        .ok_or(ApiError::OrderNotFound)?;
    let allowed = match caller.role {
        Role::Admin => true,
        Role::Customer => order.customer_id == caller.id,
        Role::Restaurant => order.restaurant_id == caller.id,
        Role::Rider => {
            order.rider_id.is_some_and(|rider| rider == caller.id)
                || offers::has_open_offer(&mut *state.db.conn().await?, id, caller.id.into())
                    .await?
        }
    };
    if !allowed {
        return Err(ApiError::OrderNotFound.into());
    }
    Ok(order)
}

pub async fn change_status(
    state: &AppState,
    caller: AuthUser,
    id: OrderId,
    to: OrderStatus,
    reason: Option<&str>,
) -> AppResult<Order> {
    let Transition { order, changed } = state
        .db
        .conn()
        .await?
        .transaction(async |conn| {
            let moved = state_machine::transition(
                &state.settings,
                conn,
                id,
                to,
                Actor::User(caller),
                reason,
            )
            .await?;
            Ok::<_, AppError>(moved)
        })
        .await
        .map_err(AppError::into_report)?;
    if changed {
        announce(state, OrderChange::Status, &order).await;
    }
    Ok(order)
}

/// What the order channel carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderChange {
    Status,
    RiderAssigned,
    RiderReleased,
}

/// Tells tracking clients about a committed change.
pub async fn announce(state: &AppState, change: OrderChange, order: &Order) {
    let event = json!({ "type": change, "order": order });
    state.redis.publish_order(order.id, &event).await;
    if let Some(rider_id) = order.rider_id {
        // The rider's other customers may now be earlier or later on the route.
        let event = json!({ "type": "route_changed" });
        state.redis.publish_rider(rider_id, &event).await;
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OrderView {
    pub id: OrderId,
    pub status: OrderStatus,
    pub total: Money,
    #[schema(example = "INR")]
    pub currency: String,
    pub payment_status: PaymentStatus,
    pub customer_id: CustomerId,
    pub restaurant_id: RestaurantId,
    pub rider_id: Option<RiderId>,
    pub items: Vec<Item>,
    pub pickup: LatLng,
    pub dropoff: LatLng,
    /// Seconds until delivery; 0 once delivered, `null` once cancelled.
    #[schema(example = 1260)]
    pub eta_seconds: Option<i64>,
    pub eta_at: Option<DateTime<Utc>>,
    /// `null` when there is no ETA, or nothing left to drive.
    pub eta_source: Option<EtaSource>,
    /// Delivery time promised when the order was placed.
    pub promised_at: DateTime<Utc>,
    #[schema(example = 1.0)]
    pub surge_multiplier: f64,
    pub placed_at: DateTime<Utc>,
    pub paid_at: Option<DateTime<Utc>>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub ready_at: Option<DateTime<Utc>>,
    pub assigned_at: Option<DateTime<Utc>>,
    pub picked_up_at: Option<DateTime<Utc>>,
    pub delivered_at: Option<DateTime<Utc>>,
    pub cancelled_at: Option<DateTime<Utc>>,
    /// Main cause when the order was delivered late.
    pub delay_reason: Option<DelayReason>,
}

/// The public JSON of an order, with a fresh ETA.
pub async fn view(state: &AppState, order: Order) -> AppResult<OrderView> {
    let live = Live::load(state, &order).await?;
    let eta = live.estimate(state, &order, Utc::now()).await;
    Ok(OrderView {
        id: order.id,
        status: order.status,
        total: order.total(),
        payment_status: order.payment_status,
        customer_id: order.customer_id,
        restaurant_id: order.restaurant_id,
        rider_id: order.rider_id,
        pickup: order.pickup(),
        dropoff: order.dropoff(),
        eta_seconds: eta.map(|e| e.seconds),
        eta_at: eta.map(|e| e.at),
        eta_source: eta.and_then(|e| e.source),
        promised_at: order.promised_at,
        surge_multiplier: live.surge,
        placed_at: order.placed_at,
        paid_at: order.paid_at,
        accepted_at: order.accepted_at,
        ready_at: order.ready_at,
        assigned_at: order.assigned_at,
        picked_up_at: order.picked_up_at,
        delivered_at: order.delivered_at,
        cancelled_at: order.cancelled_at,
        delay_reason: order.delay_reason,
        currency: order.currency,
        items: order.items.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(qty: u32, cents: Option<i64>) -> Item {
        Item {
            name: "Roll".into(),
            qty,
            price: cents.map(Money::from_cents),
        }
    }

    fn total(items: Vec<Item>, sent: Option<i64>) -> Result<i64, ApiError> {
        price(items, sent.map(Money::from_cents)).map(|(_, total)| total.cents())
    }

    #[test]
    fn totals() {
        let priced = || vec![item(2, Some(12_000)), item(1, Some(50))];
        assert_eq!(total(priced(), None), Ok(24_050));
        assert_eq!(total(priced(), Some(24_050)), Ok(24_050));
        // With a delivery fee on top of the items.
        assert_eq!(total(priced(), Some(28_050)), Ok(28_050));
        assert_eq!(total(vec![item(3, None)], Some(500)), Ok(500));
        assert_eq!(total(vec![], Some(500)), Ok(500));
        assert!(matches!(
            total(vec![], None),
            Err(ApiError::ValidationFailed(_))
        ));
        // No price is assumed for an item that has none.
        let unpriced = total(vec![item(2, Some(100)), item(3, None)], None);
        assert_eq!(
            unpriced,
            Err(ApiError::field(
                "items[1].price",
                "is required when the order has no total"
            ))
        );
    }
}
