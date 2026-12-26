//! Finds a rider for one order. Runs in the worker, never in a request handler.

use std::{collections::HashSet, time::Duration};

use chrono::Utc;
use diesel_async::AsyncConnection;
use serde_json::json;

use super::{
    offers::{Waiting, tell_rider},
    scoring::{self, Candidate},
    surge,
};
use crate::{
    db::{
        self, PgConn,
        offers::{self, NewOffer, RiderLoad},
        orders::{self, EventKind, Order, SYSTEM},
    },
    errors::{AppError, AppResult},
    redis::Nearby,
    state::AppState,
    types::{OfferId, OfferStatus, OrderId, RiderId},
};

/// How much wider to look when everyone in reach is full.
const WIDEN_BY: u32 = 4;

/// Pauses before looking again when a closer rider is locked. Such locks last for one short
/// transaction, so this is plenty; after the last one the best available rider is asked.
const WAITS_FOR_CLOSER: [Duration; 4] = [
    Duration::from_millis(20),
    Duration::from_millis(40),
    Duration::from_millis(80),
    Duration::from_millis(160),
];

/// Advances the search for a rider by one step: expire, offer, or schedule a retry.
///
/// Safe to run any number of times, concurrently, for the same order: the order row lock
/// serializes runs, and each run re-derives what to do from the rows it then reads.
pub async fn handle(state: &AppState, order_id: OrderId) -> AppResult<()> {
    let Some(order) = orders::by_id(&mut *state.db.conn().await?, order_id)
        .await?
        .filter(Order::awaits_rider)
    else {
        return Ok(());
    };
    let settings = &state.settings;
    let surge = surge::multiplier(state, &order.pickup_cell, order.pickup()).await;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let mut count = (f64::from(settings.dispatch.candidates) * surge) as u32;
    let mut waits = WAITS_FOR_CLOSER.iter();
    loop {
        // Redis is asked before the transaction, so no row lock waits on the network.
        let nearby = state
            .redis
            .nearby_online(
                order.pickup(),
                settings.dispatch.radius_m * surge,
                count,
                Utc::now(),
                settings.location.offline_after(),
            )
            .await?;
        let wait = waits.as_slice().first().copied();
        match step(state, order_id, &nearby, surge, wait.is_some()).await? {
            Outcome::Settled(open) => {
                if let Some(offer) = open {
                    tell_rider(state, offer).await;
                }
                return Ok(());
            }
            // Without this, a crowd of full riders around a busy restaurant would hide the
            // free ones a little farther away.
            Outcome::LookFarther => count = count.saturating_mul(WIDEN_BY),
            Outcome::CloserIsLocked => {
                waits.next();
                tokio::time::sleep(wait.unwrap_or_default()).await;
            }
        }
    }
}

#[derive(PartialEq, Eq)]
enum Outcome {
    /// Nothing left to do now. Carries the order's open offer, if it is waiting on one.
    Settled(Option<Waiting>),
    /// Nobody in `nearby` has room, but the search was cut short.
    LookFarther,
    /// Another transaction holds a rider closer than the best one available.
    CloserIsLocked,
}

/// One transaction: lock the order, then act on what is true under the lock.
async fn step(
    state: &AppState,
    order_id: OrderId,
    nearby: &Nearby,
    surge: f64,
    can_wait: bool,
) -> AppResult<Outcome> {
    state
        .db
        .conn()
        .await?
        .transaction(async |conn| {
            let Some(order) = orders::lock(conn, order_id)
                .await?
                .filter(Order::awaits_rider)
            else {
                return Ok(Outcome::Settled(None));
            };
            for (offer_id, rider_id) in offers::expire_overdue(conn, order_id).await? {
                let data = json!({ "offer_id": offer_id, "rider_id": rider_id });
                orders::insert_event(conn, order_id, EventKind::OfferExpired, SYSTEM, data).await?;
            }
            let next = match offers::open_until(conn, order_id).await? {
                Some((rider_id, expires_at)) => Next::AwaitOffer(Waiting {
                    rider_id,
                    expires_at,
                }),
                None => ask_someone(state, conn, &order, nearby, surge, can_wait).await?,
            };
            match next {
                Next::AwaitOffer(offer) => {
                    orders::await_offer(conn, order_id, offer.expires_at).await?;
                    Ok::<_, AppError>(Outcome::Settled(Some(offer)))
                }
                Next::Retry { round, delay } => {
                    orders::retry_dispatch(conn, order_id, round, delay).await?;
                    Ok(Outcome::Settled(None))
                }
                Next::LookFarther => Ok(Outcome::LookFarther),
                Next::CloserIsLocked => Ok(Outcome::CloserIsLocked),
            }
        })
        .await
        .map_err(AppError::into_report)
}

enum Next {
    AwaitOffer(Waiting),
    Retry { round: i32, delay: Duration },
    LookFarther,
    CloserIsLocked,
}

/// Offers the locked order to the best rider with room, if there is one. With `can_wait`,
/// makes no offer while a closer rider is locked and might turn out to be free.
async fn ask_someone(
    state: &AppState,
    conn: &mut PgConn,
    order: &Order,
    nearby: &Nearby,
    surge: f64,
    can_wait: bool,
) -> AppResult<Next> {
    let settings = &state.settings.dispatch;
    let round = order.dispatch_round;
    let asked: HashSet<RiderId> = offers::asked(conn, order.id, round)
        .await?
        .into_iter()
        .collect();
    let eligible: Vec<RiderId> = nearby
        .riders
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !asked.contains(id))
        .collect();

    let locked = offers::lock_riders(conn, &eligible).await?;
    if let Some((rider_id, distance_m)) =
        best_rider(state, conn, order, &nearby.riders, &locked, surge).await?
    {
        let closer_is_locked = nearby
            .riders
            .iter()
            .filter(|(id, metres)| *metres < distance_m && !asked.contains(id))
            .any(|(id, _)| locked.iter().all(|rider| rider.id != *id));
        if can_wait && closer_is_locked {
            return Ok(Next::CloserIsLocked);
        }
        let offer_id = OfferId::new();
        #[allow(clippy::cast_possible_truncation)] // bounded by the search radius
        let metres = distance_m.round() as i32;
        let ttl = Duration::from_secs(settings.offer_ttl_secs.into());
        let expires_at = db::now(conn).await? + ttl;
        let offer = NewOffer {
            id: offer_id,
            order_id: order.id,
            rider_id,
            status: OfferStatus::Pending,
            round,
            distance_m: metres,
            expires_at,
        };
        offers::insert(conn, &offer).await?;
        let data = json!({ "offer_id": offer_id, "rider_id": rider_id, "distance_m": metres });
        orders::insert_event(conn, order.id, EventKind::OfferCreated, SYSTEM, data).await?;
        return Ok(Next::AwaitOffer(Waiting {
            rider_id,
            expires_at,
        }));
    }

    if locked.len() < eligible.len() {
        // Another dispatch holds some of these riders; its transaction is about to end.
        return Ok(Next::Retry {
            round,
            delay: Duration::from_millis(settings.contended_retry_ms),
        });
    }
    if nearby.truncated {
        return Ok(Next::LookFarther);
    }
    orders::insert_no_rider_event(conn, order.id, round).await?;
    let waiting = order
        .ready_at
        .map_or(0, |at| (Utc::now() - at).num_seconds());
    let slow = waiting > i64::try_from(settings.slow_retry_after_secs).unwrap_or(i64::MAX);
    // Nobody who is left has room. Start over, so that those asked before can be asked
    // again; waiting for the full ones to be asked first would wait forever.
    let exhausted = !asked.is_empty();
    Ok(Next::Retry {
        round: round + i32::from(exhausted),
        delay: Duration::from_millis(if slow {
            settings.slow_retry_delay_ms
        } else {
            settings.retry_delay_ms
        }),
    })
}

/// The best-scored locked rider with spare capacity, and their distance.
async fn best_rider(
    state: &AppState,
    conn: &mut PgConn,
    order: &Order,
    nearby: &[(RiderId, f64)],
    locked: &[RiderLoad],
    surge: f64,
) -> AppResult<Option<(RiderId, f64)>> {
    let free: Vec<&RiderLoad> = locked.iter().filter(|r| r.load < r.capacity).collect();
    let busy: Vec<RiderId> = free.iter().filter(|r| r.load > 0).map(|r| r.id).collect();
    let mut carrying = if busy.is_empty() {
        Vec::new()
    } else {
        orders::active_for_riders(conn, &busy).await?
    };
    carrying.sort_by_key(|active| active.rider_id);

    Ok(nearby
        .iter()
        .filter_map(|&(id, distance_m)| {
            let rider = free.iter().find(|rider| rider.id == id)?;
            let start = carrying.partition_point(|active| active.rider_id < id);
            let end = carrying.partition_point(|active| active.rider_id <= id);
            let candidate = Candidate {
                distance_m,
                load: rider.load,
                carrying: carrying.get(start..end).unwrap_or_default(),
            };
            let score = scoring::score(
                &state.settings.batching,
                &candidate,
                order.pickup(),
                order.dropoff(),
                surge,
            );
            Some((score, id, distance_m))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, id, distance_m)| (id, distance_m)))
}
