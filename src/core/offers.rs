use std::time::Duration;

use chrono::{DateTime, Utc};
use diesel_async::AsyncConnection;
use serde_json::json;

use super::{
    orders::{OrderChange, announce},
    state_machine::Actor,
};
use crate::{
    auth::AuthUser,
    db::{
        offers::{self, OpenOffer},
        orders::{self, EventKind, Order, SYSTEM},
    },
    errors::{ApiError, AppError, AppResult},
    state::AppState,
    types::{OfferId, OfferStatus, OrderId, OrderStatus, RiderId},
};

/// How long past an offer's end its rider is still thought to hold one. Covers clocks that
/// disagree and a marker written a moment late.
const MARKER_MARGIN_SECS: i64 = 5;
const MARKER_ATTEMPTS: u32 = 3;

/// An offer that its rider has not answered yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waiting {
    pub rider_id: RiderId,
    pub expires_at: DateTime<Utc>,
}

/// Lets the rider's polling find a committed offer.
///
/// Riders poll every second or so and almost always find nothing. A marker in Redis says
/// whether there can be anything, so only the polls that matter reach Postgres. Without the
/// marker the rider does not see the offer, and it lapses and goes to the next rider; hence
/// the retries.
pub async fn tell_rider(state: &AppState, offer: Waiting) {
    if !state.settings.dispatch.offer_markers {
        return;
    }
    let ttl = (offer.expires_at - Utc::now()).num_seconds() + MARKER_MARGIN_SECS;
    for attempt in 1..=MARKER_ATTEMPTS {
        match state.redis.mark_offer(offer.rider_id, ttl).await {
            Ok(()) => return,
            Err(error) if attempt == MARKER_ATTEMPTS => {
                tracing::error!(?error, rider = %offer.rider_id, "cannot mark an offer");
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Offers the rider can still accept, oldest first.
pub async fn open_for(state: &AppState, rider_id: RiderId) -> AppResult<Vec<OpenOffer>> {
    let may_hold_one = !state.settings.dispatch.offer_markers
        || state
            .redis
            .may_hold_offer(rider_id)
            .await
            .unwrap_or_else(|error| {
                // Postgres knows either way.
                tracing::warn!(?error, "offer markers unavailable, asking the database");
                true
            });
    if !may_hold_one {
        return Ok(Vec::new());
    }
    offers::open_for_rider(&mut *state.db.conn().await?, rider_id).await
}

/// Turns an open offer into an assignment, or changes nothing.
///
/// Repeating a successful accept succeeds again, so a rider app may retry after a lost reply.
pub async fn accept(
    state: &AppState,
    caller: AuthUser,
    rider_id: RiderId,
    offer_id: OfferId,
) -> AppResult<Order> {
    let (order, assigned) = state
        .db
        .conn()
        .await?
        .transaction(async |conn| {
            let order_id = offers::by_id(conn, offer_id)
                .await?
                .filter(|offer| offer.rider_id == rider_id)
                .ok_or(ApiError::OfferNotFound)?
                .order_id;

            // Lock order: order, offer, rider.
            let order = orders::lock(conn, order_id)
                .await?
                .ok_or(ApiError::OrderNotFound)?;
            if !offers::accept(conn, offer_id).await? {
                let offer = offers::by_id(conn, offer_id).await?;
                let already_ours = order.rider_id == Some(rider_id)
                    && offer.is_some_and(|offer| offer.status == OfferStatus::Accepted);
                return if already_ours {
                    Ok((order, false))
                } else {
                    Err(ApiError::OfferNotPending.into())
                };
            }
            if !order.awaits_rider() {
                return Err(ApiError::OrderNotAssignable.into());
            }
            if !offers::take_capacity(conn, rider_id).await? {
                return Err(ApiError::RiderAtCapacity.into());
            }
            let order = orders::assign_rider(conn, order_id, rider_id).await?;
            let actor = Actor::User(caller).event();
            let data = json!({ "offer_id": offer_id, "rider_id": rider_id });
            for kind in [EventKind::OfferAccepted, EventKind::RiderAssigned] {
                orders::insert_event(conn, order_id, kind, actor, data.clone()).await?;
            }
            Ok::<_, AppError>((order, true))
        })
        .await
        .map_err(AppError::into_report)?;

    if assigned {
        announce(state, OrderChange::RiderAssigned, &order).await;
    }
    Ok(order)
}

/// Takes an order back from a rider who went silent before picking it up, and sends it to
/// dispatch again. Does nothing if the order has moved on. Food already picked up stays with
/// its rider: nobody else could deliver it.
pub async fn release(state: &AppState, rider_id: RiderId, order_id: OrderId) -> AppResult<()> {
    let released = state
        .db
        .conn()
        .await?
        .transaction(async |conn| {
            let held = orders::lock(conn, order_id).await?.is_some_and(|order| {
                order.status == OrderStatus::Ready && order.rider_id == Some(rider_id)
            });
            if !held {
                return Ok(None);
            }
            offers::cancel_accepted(conn, order_id).await?;
            offers::release_capacity(conn, rider_id).await?;
            let order = orders::release_from_rider(conn, order_id).await?;
            let data = json!({ "rider_id": rider_id });
            orders::insert_event(conn, order_id, EventKind::RiderReleased, SYSTEM, data).await?;
            Ok::<_, AppError>(Some(order))
        })
        .await
        .map_err(AppError::into_report)?;

    if let Some(order) = released {
        tracing::info!(%order_id, %rider_id, "rider went silent, order returned to dispatch");
        announce(state, OrderChange::RiderReleased, &order).await;
    }
    Ok(())
}
