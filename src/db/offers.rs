use chrono::{DateTime, Utc};
use diesel::prelude::*;
use diesel_async::RunQueryDsl;

use super::{
    PgConn, clock_timestamp,
    schema::{offers, orders, riders},
    transaction_timestamp,
};
use crate::{
    errors::{AppResult, DbResultExt},
    types::{LatLng, Money, OfferId, OfferStatus, OrderId, RestaurantId, RiderId},
};

#[derive(Debug, Queryable, Selectable)]
#[diesel(table_name = offers, check_for_backend(diesel::pg::Pg))]
pub struct Offer {
    pub order_id: OrderId,
    pub rider_id: RiderId,
    pub status: OfferStatus,
}

/// Withdraws the open offer of an order that stopped needing a rider.
pub async fn cancel_pending(conn: &mut PgConn, order_id: OrderId) -> AppResult<()> {
    diesel::update(
        offers::table
            .filter(offers::order_id.eq(order_id))
            .filter(offers::status.eq(OfferStatus::Pending)),
    )
    .set((
        offers::status.eq(OfferStatus::Cancelled),
        offers::responded_at.eq(transaction_timestamp().nullable()),
    ))
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

pub async fn has_open_offer(
    conn: &mut PgConn,
    order_id: OrderId,
    rider_id: RiderId,
) -> AppResult<bool> {
    diesel::select(diesel::dsl::exists(
        offers::table
            .filter(offers::order_id.eq(order_id))
            .filter(offers::rider_id.eq(rider_id))
            .filter(offers::status.eq(OfferStatus::Pending))
            .filter(offers::expires_at.gt(transaction_timestamp())),
    ))
    .get_result(conn)
    .await
    .db()
}

/// Closes the order's offer if its time ran out. This is the only place offers expire;
/// everywhere else an overdue offer is excluded by its `expires_at`.
pub async fn expire_overdue(
    conn: &mut PgConn,
    order_id: OrderId,
) -> AppResult<Vec<(OfferId, RiderId)>> {
    diesel::update(
        offers::table
            .filter(offers::order_id.eq(order_id))
            .filter(offers::status.eq(OfferStatus::Pending))
            .filter(offers::expires_at.le(transaction_timestamp())),
    )
    .set((
        offers::status.eq(OfferStatus::Expired),
        offers::responded_at.eq(transaction_timestamp().nullable()),
    ))
    .returning((offers::id, offers::rider_id))
    .get_results(conn)
    .await
    .db()
}

/// Who holds the order's open offer and when it runs out, if it has one.
pub async fn open_until(
    conn: &mut PgConn,
    order_id: OrderId,
) -> AppResult<Option<(RiderId, DateTime<Utc>)>> {
    offers::table
        .filter(offers::order_id.eq(order_id))
        .filter(offers::status.eq(OfferStatus::Pending))
        .select((offers::rider_id, offers::expires_at))
        .first(conn)
        .await
        .optional()
        .db()
}

/// Riders already asked in this round.
pub async fn asked(conn: &mut PgConn, order_id: OrderId, round: i32) -> AppResult<Vec<RiderId>> {
    offers::table
        .filter(offers::order_id.eq(order_id))
        .filter(offers::round.eq(round))
        .select(offers::rider_id)
        .load(conn)
        .await
        .db()
}

#[derive(Debug, Clone, Copy, Queryable)]
pub struct RiderLoad {
    pub id: RiderId,
    pub capacity: i32,
    /// Assigned orders plus open offers.
    pub load: i32,
}

/// Locks whichever of the riders no other transaction holds, and reads their load.
///
/// Two statements on purpose. The open-offer count must use a snapshot taken after the locks
/// are held: folded into one statement, it could miss an offer that the previous lock holder
/// committed between our snapshot and our lock, and overbook the rider.
pub async fn lock_riders(conn: &mut PgConn, candidates: &[RiderId]) -> AppResult<Vec<RiderLoad>> {
    let mut locked: Vec<RiderLoad> = riders::table
        .filter(riders::id.eq_any(candidates))
        .order(riders::id)
        .select((riders::id, riders::capacity, riders::active_load))
        .for_update()
        .skip_locked()
        .load(conn)
        .await
        .db()?;

    let ids: Vec<RiderId> = locked.iter().map(|rider| rider.id).collect();
    let open: Vec<(RiderId, i64)> = offers::table
        .filter(offers::rider_id.eq_any(&ids))
        .filter(offers::status.eq(OfferStatus::Pending))
        .filter(offers::expires_at.gt(transaction_timestamp()))
        .group_by(offers::rider_id)
        .select((offers::rider_id, diesel::dsl::count_star()))
        .load(conn)
        .await
        .db()?;
    for (id, count) in open {
        if let Some(rider) = locked.iter_mut().find(|rider| rider.id == id) {
            rider.load = rider
                .load
                .saturating_add(i32::try_from(count).unwrap_or(i32::MAX));
        }
    }
    Ok(locked)
}

/// A `PENDING` offer about to be made.
#[derive(Insertable)]
#[diesel(table_name = offers)]
pub struct NewOffer {
    pub id: OfferId,
    pub order_id: OrderId,
    pub rider_id: RiderId,
    pub status: OfferStatus,
    pub round: i32,
    pub distance_m: i32,
    pub expires_at: DateTime<Utc>,
}

pub async fn insert(conn: &mut PgConn, offer: &NewOffer) -> AppResult<()> {
    diesel::insert_into(offers::table)
        .values(offer)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

pub async fn by_id(conn: &mut PgConn, id: OfferId) -> AppResult<Option<Offer>> {
    offers::table
        .find(id)
        .select(Offer::as_select())
        .first(conn)
        .await
        .optional()
        .db()
}

/// `false` when the offer is not open any more.
pub async fn accept(conn: &mut PgConn, id: OfferId) -> AppResult<bool> {
    let accepted = diesel::update(
        offers::table
            .find(id)
            .filter(offers::status.eq(OfferStatus::Pending))
            // Not the transaction's start: it may have waited long for the order lock.
            .filter(offers::expires_at.gt(clock_timestamp())),
    )
    .set((
        offers::status.eq(OfferStatus::Accepted),
        offers::responded_at.eq(transaction_timestamp().nullable()),
    ))
    .execute(conn)
    .await
    .db()?;
    Ok(accepted == 1)
}

/// Voids the accepted offer of an order taken back from its rider, so another can be accepted.
pub async fn cancel_accepted(conn: &mut PgConn, order_id: OrderId) -> AppResult<()> {
    diesel::update(
        offers::table
            .filter(offers::order_id.eq(order_id))
            .filter(offers::status.eq(OfferStatus::Accepted)),
    )
    .set(offers::status.eq(OfferStatus::Cancelled))
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// `false` when the rider is full. The condition is part of the `UPDATE`, so concurrent calls
/// cannot overshoot; no database constraint backs this up.
pub async fn take_capacity(conn: &mut PgConn, rider_id: RiderId) -> AppResult<bool> {
    let taken = diesel::update(
        riders::table
            .find(rider_id)
            .filter(riders::active_load.lt(riders::capacity)),
    )
    .set(riders::active_load.eq(riders::active_load + 1))
    .execute(conn)
    .await
    .db()?;
    Ok(taken == 1)
}

/// Gives back the capacity a delivered or cancelled order was using.
pub async fn release_capacity(conn: &mut PgConn, rider_id: RiderId) -> AppResult<()> {
    diesel::update(
        riders::table
            .find(rider_id)
            .filter(riders::active_load.gt(0)),
    )
    .set(riders::active_load.eq(riders::active_load - 1))
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

#[derive(Debug, Queryable)]
pub struct OpenOffer {
    pub id: OfferId,
    pub order_id: OrderId,
    pub expires_at: DateTime<Utc>,
    pub distance_m: i32,
    pub restaurant_id: RestaurantId,
    pub total: Money,
    pickup: (f64, f64),
    dropoff: (f64, f64),
}

impl OpenOffer {
    pub const fn pickup(&self) -> LatLng {
        LatLng::new(self.pickup.0, self.pickup.1)
    }

    pub const fn dropoff(&self) -> LatLng {
        LatLng::new(self.dropoff.0, self.dropoff.1)
    }
}

/// Offers the rider can still accept, oldest first.
pub async fn open_for_rider(conn: &mut PgConn, rider_id: RiderId) -> AppResult<Vec<OpenOffer>> {
    offers::table
        .inner_join(orders::table)
        .filter(offers::rider_id.eq(rider_id))
        .filter(offers::status.eq(OfferStatus::Pending))
        .filter(offers::expires_at.gt(transaction_timestamp()))
        .order(offers::created_at)
        .select((
            offers::id,
            offers::order_id,
            offers::expires_at,
            offers::distance_m,
            orders::restaurant_id,
            orders::total_cents,
            (orders::pickup_lat, orders::pickup_lng),
            (orders::dropoff_lat, orders::dropoff_lng),
        ))
        .load(conn)
        .await
        .db()
}

/// How many riders let an offer for this order lapse.
pub async fn count_expired(conn: &mut PgConn, order_id: OrderId) -> AppResult<i64> {
    offers::table
        .filter(offers::order_id.eq(order_id))
        .filter(offers::status.eq(OfferStatus::Expired))
        .count()
        .get_result(conn)
        .await
        .db()
}
