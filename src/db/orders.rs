use std::{collections::HashMap, time::Duration};

use chrono::{DateTime, Utc};
use diesel::{
    deserialize::{self, FromSql, FromSqlRow},
    dsl::count_star,
    expression::AsExpression,
    pg::{Pg, PgValue},
    prelude::*,
    serialize::{self, Output, ToSql},
    sql_types::Jsonb,
};
use diesel_async::{AsyncConnection, RunQueryDsl};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{
    PgConn, now,
    schema::{offers, order_events, orders},
    transaction_timestamp,
};
use crate::{
    errors::{AppError, AppResult, DbResultExt},
    types::{
        AccountId, CustomerId, DelayReason, LatLng, Money, OfferStatus, OrderId, OrderStatus,
        PaymentStatus, RestaurantId, RiderId, Role,
    },
};

const FINISHED: [OrderStatus; 2] = [OrderStatus::Delivered, OrderStatus::Cancelled];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Item {
    #[schema(example = "Paneer Roll")]
    pub name: String,
    #[schema(example = 2)]
    pub qty: u32,
    /// Unit price. `null` when only an order total was given.
    pub price: Option<Money>,
}

/// The `items` column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, AsExpression, FromSqlRow)]
#[serde(transparent)]
#[diesel(sql_type = Jsonb)]
pub struct Items(pub Vec<Item>);

impl ToSql<Jsonb, Pg> for Items {
    fn to_sql<'b>(&'b self, out: &mut Output<'b, '_, Pg>) -> serialize::Result {
        let value = serde_json::to_value(&self.0)?;
        <Value as ToSql<Jsonb, Pg>>::to_sql(&value, &mut out.reborrow())
    }
}

impl FromSql<Jsonb, Pg> for Items {
    fn from_sql(bytes: PgValue<'_>) -> deserialize::Result<Self> {
        let value = <Value as FromSql<Jsonb, Pg>>::from_sql(bytes)?;
        Ok(Self(serde_json::from_value(value)?))
    }
}

/// An `orders` row. Serializable so that it can travel on the order's pub/sub channel.
#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = orders, check_for_backend(Pg))]
pub struct Order {
    pub id: OrderId,
    pub customer_id: CustomerId,
    pub restaurant_id: RestaurantId,
    pub rider_id: Option<RiderId>,
    pub status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub items: Items,
    pub total_cents: i64,
    pub currency: String,
    pub pickup_lat: f64,
    pub pickup_lng: f64,
    pub dropoff_lat: f64,
    pub dropoff_lng: f64,
    pub pickup_cell: String,
    #[serde(skip)]
    pub request_hash: Option<Vec<u8>>,
    pub placed_at: DateTime<Utc>,
    pub paid_at: Option<DateTime<Utc>>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub ready_at: Option<DateTime<Utc>>,
    pub assigned_at: Option<DateTime<Utc>>,
    pub picked_up_at: Option<DateTime<Utc>>,
    pub delivered_at: Option<DateTime<Utc>>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub promised_at: DateTime<Utc>,
    pub next_dispatch_at: Option<DateTime<Utc>>,
    pub dispatch_round: i32,
    pub delay_reason: Option<DelayReason>,
    /// Bumped by every change a tracking client can see.
    pub version: i32,
}

impl Order {
    pub const fn pickup(&self) -> LatLng {
        LatLng::new(self.pickup_lat, self.pickup_lng)
    }

    pub const fn dropoff(&self) -> LatLng {
        LatLng::new(self.dropoff_lat, self.dropoff_lng)
    }

    pub const fn total(&self) -> Money {
        Money::from_cents(self.total_cents)
    }

    /// `READY` with nobody assigned: the dispatcher's working set.
    pub fn awaits_rider(&self) -> bool {
        self.status == OrderStatus::Ready && self.rider_id.is_none()
    }
}

#[derive(Insertable)]
#[diesel(table_name = orders)]
pub struct NewOrder<'a> {
    pub id: OrderId,
    pub customer_id: CustomerId,
    pub restaurant_id: RestaurantId,
    pub status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub items: &'a Items,
    pub total_cents: Money,
    pub currency: &'a str,
    pub pickup_lat: f64,
    pub pickup_lng: f64,
    pub dropoff_lat: f64,
    pub dropoff_lng: f64,
    pub pickup_cell: &'a str,
    pub idempotency_key: &'a str,
    pub request_hash: &'a [u8],
    pub promised_at: DateTime<Utc>,
}

/// Returns `None` when the customer already used this idempotency key. A concurrent insert
/// with the same key makes this statement wait on the unique index until the other commits.
pub async fn insert(conn: &mut PgConn, new: &NewOrder<'_>) -> AppResult<Option<Order>> {
    diesel::insert_into(orders::table)
        .values(new)
        .on_conflict((orders::customer_id, orders::idempotency_key))
        .filter_target(orders::idempotency_key.is_not_null())
        .do_nothing()
        .returning(Order::as_returning())
        .get_result(conn)
        .await
        .optional()
        .db()
}

pub async fn by_idempotency_key(
    conn: &mut PgConn,
    customer_id: CustomerId,
    key: &str,
) -> AppResult<Order> {
    orders::table
        .filter(orders::customer_id.eq(customer_id))
        .filter(orders::idempotency_key.eq(key))
        .select(Order::as_select())
        .first(conn)
        .await
        .db()
}

pub async fn by_id(conn: &mut PgConn, id: OrderId) -> AppResult<Option<Order>> {
    orders::table
        .find(id)
        .select(Order::as_select())
        .first(conn)
        .await
        .optional()
        .db()
}

/// Takes the order row lock, the first lock of every multi-row transaction.
pub async fn lock(conn: &mut PgConn, id: OrderId) -> AppResult<Option<Order>> {
    orders::table
        .find(id)
        .select(Order::as_select())
        .for_update()
        .first(conn)
        .await
        .optional()
        .db()
}

/// The columns a status change may touch; `None` leaves a column alone.
#[derive(Default, AsChangeset)]
#[diesel(table_name = orders)]
struct StageChange<'a> {
    accepted_at: Option<DateTime<Utc>>,
    ready_at: Option<DateTime<Utc>>,
    picked_up_at: Option<DateTime<Utc>>,
    delivered_at: Option<DateTime<Utc>>,
    cancelled_at: Option<DateTime<Utc>>,
    cancelled_by: Option<&'a str>,
    cancel_reason: Option<&'a str>,
    /// `Some(None)` writes NULL.
    next_dispatch_at: Option<Option<DateTime<Utc>>>,
}

/// Moves a locked order to `to`, stamping the stage time. Entering `READY` also makes the
/// order due for dispatch; every other status takes it out of the dispatch queue.
pub async fn set_status(
    conn: &mut PgConn,
    id: OrderId,
    from: OrderStatus,
    to: OrderStatus,
    actor_role: &str,
    reason: Option<&str>,
) -> AppResult<Order> {
    let at = Some(now(conn).await?);
    let idle = StageChange {
        next_dispatch_at: Some(None),
        ..StageChange::default()
    };
    let change = match to {
        OrderStatus::Placed => idle,
        OrderStatus::Accepted => StageChange {
            accepted_at: at,
            ..idle
        },
        OrderStatus::Ready => StageChange {
            ready_at: at,
            next_dispatch_at: Some(at),
            ..idle
        },
        OrderStatus::PickedUp => StageChange {
            picked_up_at: at,
            ..idle
        },
        OrderStatus::Delivered => StageChange {
            delivered_at: at,
            ..idle
        },
        OrderStatus::Cancelled => StageChange {
            cancelled_at: at,
            cancelled_by: Some(actor_role),
            cancel_reason: reason,
            ..idle
        },
    };
    diesel::update(orders::table.find(id).filter(orders::status.eq(from)))
        .set((
            change,
            orders::status.eq(to),
            orders::version.eq(orders::version + 1),
            orders::updated_at.eq(transaction_timestamp()),
        ))
        .returning(Order::as_returning())
        .get_result(conn)
        .await
        .db()
}

pub async fn set_payment_status(
    conn: &mut PgConn,
    id: OrderId,
    status: PaymentStatus,
) -> AppResult<Order> {
    #[derive(AsChangeset)]
    #[diesel(table_name = orders)]
    struct PaymentChange {
        payment_status: PaymentStatus,
        paid_at: Option<DateTime<Utc>>,
    }

    let paid_at = match status {
        PaymentStatus::Paid => Some(now(conn).await?),
        PaymentStatus::Unpaid | PaymentStatus::Failed => None,
    };
    diesel::update(orders::table.find(id))
        .set((
            PaymentChange {
                payment_status: status,
                paid_at,
            },
            orders::version.eq(orders::version + 1),
            orders::updated_at.eq(transaction_timestamp()),
        ))
        .returning(Order::as_returning())
        .get_result(conn)
        .await
        .db()
}

/// Hands a locked, unassigned order to a rider and takes it out of the dispatch queue.
pub async fn assign_rider(conn: &mut PgConn, id: OrderId, rider_id: RiderId) -> AppResult<Order> {
    diesel::update(orders::table.find(id).filter(orders::rider_id.is_null()))
        .set((
            orders::rider_id.eq(rider_id),
            orders::assigned_at.eq(transaction_timestamp().nullable()),
            orders::next_dispatch_at.eq(None::<DateTime<Utc>>),
            orders::version.eq(orders::version + 1),
            orders::updated_at.eq(transaction_timestamp()),
        ))
        .returning(Order::as_returning())
        .get_result(conn)
        .await
        .db()
}

/// Takes a locked `READY` order back from its rider and makes it due for dispatch.
pub async fn release_from_rider(conn: &mut PgConn, id: OrderId) -> AppResult<Order> {
    diesel::update(
        orders::table
            .find(id)
            .filter(orders::status.eq(OrderStatus::Ready)),
    )
    .set((
        orders::rider_id.eq(None::<RiderId>),
        orders::assigned_at.eq(None::<DateTime<Utc>>),
        orders::next_dispatch_at.eq(transaction_timestamp().nullable()),
        orders::version.eq(orders::version + 1),
        orders::updated_at.eq(transaction_timestamp()),
    ))
    .returning(Order::as_returning())
    .get_result(conn)
    .await
    .db()
}

/// `READY` orders that have been with their rider for at least `held_for`.
pub async fn awaiting_pickup(
    conn: &mut PgConn,
    held_for: Duration,
) -> AppResult<Vec<(OrderId, RiderId)>> {
    let since = now(conn).await? - held_for;
    orders::table
        .filter(orders::status.eq(OrderStatus::Ready))
        .filter(orders::rider_id.is_not_null())
        .filter(orders::assigned_at.le(since))
        .select((orders::id, orders::rider_id.assume_not_null()))
        .load(conn)
        .await
        .db()
}

/// Leases orders whose dispatch time has come, oldest `READY` first.
///
/// Pushing `next_dispatch_at` into the future is the lease: if the order is not dealt with by
/// then, it simply becomes due again. `SKIP LOCKED` lets any number of relays run side by side.
pub async fn lease_due(conn: &mut PgConn, lease_secs: u32, batch: u32) -> AppResult<Vec<OrderId>> {
    conn.transaction(async |conn| {
        let due: Vec<OrderId> = orders::table
            .filter(orders::status.eq(OrderStatus::Ready))
            .filter(orders::rider_id.is_null())
            .filter(orders::next_dispatch_at.le(transaction_timestamp().nullable()))
            .order(orders::ready_at)
            .limit(i64::from(batch))
            .select(orders::id)
            .for_update()
            .skip_locked()
            .load(conn)
            .await?;
        if !due.is_empty() {
            let lease = now(conn).await? + Duration::from_secs(lease_secs.into());
            diesel::update(orders::table.filter(orders::id.eq_any(&due)))
                .set(orders::next_dispatch_at.eq(lease))
                .execute(conn)
                .await?;
        }
        Ok::<_, AppError>(due)
    })
    .await
    .map_err(AppError::into_report)
}

/// An offer is out: come back when it expires.
pub async fn await_offer(
    conn: &mut PgConn,
    id: OrderId,
    expires_at: DateTime<Utc>,
) -> AppResult<()> {
    diesel::update(orders::table.find(id))
        .set((
            orders::next_dispatch_at.eq(expires_at),
            orders::dispatch_attempts.eq(orders::dispatch_attempts + 1),
        ))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Nobody could be asked: try again later, in `round`.
pub async fn retry_dispatch(
    conn: &mut PgConn,
    id: OrderId,
    round: i32,
    delay: Duration,
) -> AppResult<()> {
    let due = now(conn).await? + delay;
    diesel::update(orders::table.find(id))
        .set((
            orders::next_dispatch_at.eq(due),
            orders::dispatch_round.eq(round),
        ))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// What a rider still has to pick up or drop off.
#[derive(Debug, Clone, Queryable)]
pub struct ActiveOrder {
    pub rider_id: RiderId,
    pub id: OrderId,
    pub status: OrderStatus,
    pub pickup_lat: f64,
    pub pickup_lng: f64,
    pub dropoff_lat: f64,
    pub dropoff_lng: f64,
}

impl ActiveOrder {
    pub const fn pickup(&self) -> LatLng {
        LatLng::new(self.pickup_lat, self.pickup_lng)
    }

    pub const fn dropoff(&self) -> LatLng {
        LatLng::new(self.dropoff_lat, self.dropoff_lng)
    }
}

pub async fn active_for_riders(
    conn: &mut PgConn,
    riders: &[RiderId],
) -> AppResult<Vec<ActiveOrder>> {
    orders::table
        .filter(orders::rider_id.eq_any(riders))
        .filter(orders::status.eq_any([OrderStatus::Ready, OrderStatus::PickedUp]))
        .order(orders::assigned_at)
        .select((
            orders::rider_id.assume_not_null(),
            orders::id,
            orders::status,
            orders::pickup_lat,
            orders::pickup_lng,
            orders::dropoff_lat,
            orders::dropoff_lng,
        ))
        .load(conn)
        .await
        .db()
}

pub async fn count_unassigned_in_cell(conn: &mut PgConn, cell: &str) -> AppResult<i64> {
    orders::table
        .filter(orders::status.eq(OrderStatus::Ready))
        .filter(orders::rider_id.is_null())
        .filter(orders::pickup_cell.eq(cell))
        .count()
        .get_result(conn)
        .await
        .db()
}

/// `order_events.kind`.
#[derive(Debug, Clone, Copy)]
pub enum EventKind {
    OrderPlaced,
    StatusChanged { from: OrderStatus, to: OrderStatus },
    PaymentSucceeded,
    PaymentFailed,
    OfferCreated,
    OfferExpired,
    OfferAccepted,
    RiderAssigned,
    RiderReleased,
    DispatchNoRider,
}

impl EventKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::OrderPlaced => "ORDER_PLACED",
            Self::StatusChanged { .. } => "STATUS_CHANGED",
            Self::PaymentSucceeded => "PAYMENT_SUCCEEDED",
            Self::PaymentFailed => "PAYMENT_FAILED",
            Self::OfferCreated => "OFFER_CREATED",
            Self::OfferExpired => "OFFER_EXPIRED",
            Self::OfferAccepted => "OFFER_ACCEPTED",
            Self::RiderAssigned => "RIDER_ASSIGNED",
            Self::RiderReleased => "RIDER_RELEASED",
            Self::DispatchNoRider => "DISPATCH_NO_RIDER",
        }
    }
}

/// Who caused an event: a user, or the service itself.
#[derive(Debug, Clone, Copy)]
pub struct EventActor {
    pub id: Option<AccountId>,
    pub role: &'static str,
}

pub const SYSTEM: EventActor = EventActor {
    id: None,
    role: "system",
};

/// Appends to the order's audit log, in the transaction that made the change.
pub async fn insert_event(
    conn: &mut PgConn,
    order_id: OrderId,
    kind: EventKind,
    actor: EventActor,
    data: Value,
) -> AppResult<()> {
    let (from, to) = match kind {
        EventKind::StatusChanged { from, to } => (Some(from), Some(to)),
        _ => (None, None),
    };
    diesel::insert_into(order_events::table)
        .values((
            order_events::order_id.eq(order_id),
            order_events::kind.eq(kind.as_str()),
            order_events::from_status.eq(from),
            order_events::to_status.eq(to),
            order_events::actor_id.eq(actor.id),
            order_events::actor_role.eq(actor.role),
            order_events::data.eq(data),
        ))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Records that a dispatch round found nobody, once per round however often it is retried.
/// The caller holds the order lock, so nobody inserts between the check and the insert.
pub async fn insert_no_rider_event(
    conn: &mut PgConn,
    order_id: OrderId,
    round: i32,
) -> AppResult<()> {
    let data = json!({ "round": round });
    let recorded: bool = diesel::select(diesel::dsl::exists(
        order_events::table
            .filter(order_events::order_id.eq(order_id))
            .filter(order_events::kind.eq(EventKind::DispatchNoRider.as_str()))
            .filter(order_events::data.eq(&data)),
    ))
    .get_result(conn)
    .await
    .db()?;
    if recorded {
        return Ok(());
    }
    insert_event(conn, order_id, EventKind::DispatchNoRider, SYSTEM, data).await
}

pub async fn set_delay(
    conn: &mut PgConn,
    id: OrderId,
    reason: DelayReason,
    late_secs: i64,
) -> AppResult<()> {
    diesel::update(orders::table.find(id))
        .set((
            orders::delay_reason.eq(reason),
            orders::delay_secs.eq(i32::try_from(late_secs).unwrap_or(i32::MAX)),
        ))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Orders delivered since `since`, counted by delay reason. On-time orders count as `None`.
pub async fn delivered_by_delay(
    conn: &mut PgConn,
    since: DateTime<Utc>,
) -> AppResult<Vec<(DelayReason, i64)>> {
    let counts: Vec<(Option<DelayReason>, i64)> = orders::table
        .filter(orders::status.eq(OrderStatus::Delivered))
        .filter(orders::delivered_at.ge(since))
        .group_by(orders::delay_reason)
        .select((orders::delay_reason, count_star()))
        .load(conn)
        .await
        .db()?;
    Ok(counts
        .into_iter()
        .map(|(reason, count)| (reason.unwrap_or(DelayReason::None), count))
        .collect())
}

/// Undelivered orders past their promise, most overdue first, with their lapsed offers.
pub async fn overdue(conn: &mut PgConn, limit: u32) -> AppResult<Vec<(Order, i64)>> {
    let late: Vec<Order> = orders::table
        .filter(orders::status.ne_all(FINISHED))
        .filter(orders::promised_at.lt(transaction_timestamp()))
        .order(orders::promised_at)
        .limit(i64::from(limit))
        .select(Order::as_select())
        .load(conn)
        .await
        .db()?;
    let ids: Vec<OrderId> = late.iter().map(|order| order.id).collect();
    let expired: HashMap<OrderId, i64> = offers::table
        .filter(offers::order_id.eq_any(ids))
        .filter(offers::status.eq(OfferStatus::Expired))
        .group_by(offers::order_id)
        .select((offers::order_id, count_star()))
        .load::<(OrderId, i64)>(conn)
        .await
        .db()?
        .into_iter()
        .collect();
    Ok(late
        .into_iter()
        .map(|order| {
            let lapsed = expired.get(&order.id).copied().unwrap_or(0);
            (order, lapsed)
        })
        .collect())
}

/// The user's orders, unfinished ones first, then newest first.
pub async fn recent_for(
    conn: &mut PgConn,
    role: Role,
    user: AccountId,
    limit: u32,
) -> AppResult<Vec<Order>> {
    let mine = orders::table.select(Order::as_select()).into_boxed();
    let mine = match role {
        Role::Customer => mine.filter(orders::customer_id.eq(user)),
        Role::Restaurant => mine.filter(orders::restaurant_id.eq(user)),
        Role::Rider => mine.filter(orders::rider_id.eq(user)),
        Role::Admin => return Ok(Vec::new()),
    };
    mine.order((
        orders::status.eq_any(FINISHED).asc(),
        orders::placed_at.desc(),
    ))
    .limit(i64::from(limit))
    .load(conn)
    .await
    .db()
}
