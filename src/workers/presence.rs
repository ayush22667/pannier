use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use serde_json::json;
use tokio::time::MissedTickBehavior;

use crate::{
    core::offers,
    db::orders,
    errors::AppResult,
    state::AppState,
    types::{OrderId, RiderId},
};

/// Riders holding an order whom Redis does not know, and since when that has been so.
type Unknown = HashMap<RiderId, Instant>;

/// Acts on riders that stopped pinging: frees the orders they have not picked up, drops them
/// from the map, and tells whoever is tracking them.
pub async fn run(state: AppState) {
    let every = Duration::from_millis(state.settings.location.sweep_interval_ms);
    let mut ticks = tokio::time::interval(every);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut unknown = Unknown::new();
    loop {
        tokio::select! {
            // Shutdown wins over work that is also due.
            biased;
            () = state.cancel.cancelled() => return,
            _ = ticks.tick() => {}
        }
        let cutoff = Utc::now() - state.settings.location.offline_after();
        // Before the sweep, which forgets when a silent rider was last seen.
        if let Err(error) = free_stranded_orders(&state, cutoff, &mut unknown).await {
            tracing::warn!(?error, "cannot check for stranded orders");
        }
        if let Err(error) = sweep(&state, cutoff).await {
            tracing::warn!(?error, "presence sweep failed");
        }
    }
}

/// Works from the orders rather than from the moment a rider goes offline, so an order missed
/// once (a crash, a failed write) is found again on the next pass.
async fn free_stranded_orders(
    state: &AppState,
    cutoff: DateTime<Utc>,
    unknown: &mut Unknown,
) -> AppResult<()> {
    let offline_after = state.settings.location.offline_after();
    // Accepting is a sign of life too, so a fresh assignment gets the full time.
    let held = orders::awaiting_pickup(&mut *state.db.conn().await?, offline_after).await?;
    let riders: Vec<RiderId> = held.iter().map(|(_, rider)| *rider).collect();
    let seen = state.redis.last_seen_ms(&riders).await?;

    unknown.retain(|rider, _| riders.contains(rider));
    #[allow(clippy::cast_precision_loss)] // unix milliseconds stay below 2^53
    let cutoff_ms = cutoff.timestamp_millis() as f64;
    let mut stranded: Vec<(OrderId, RiderId)> = Vec::new();
    for ((order, rider), seen) in held.into_iter().zip(seen) {
        let silent = match seen {
            Some(at) => {
                unknown.remove(&rider);
                at < cutoff_ms
            }
            // Swept earlier, or Redis lost its data. In the second case every rider looks
            // like this until their next ping, so wait for one before taking orders away.
            None => unknown.entry(rider).or_insert_with(Instant::now).elapsed() >= offline_after,
        };
        if silent {
            stranded.push((order, rider));
        }
    }
    for (order, rider) in stranded {
        if let Err(error) = offers::release(state, rider, order).await {
            tracing::error!(?error, %order, %rider, "cannot free a stranded order");
        }
    }
    Ok(())
}

async fn sweep(state: &AppState, cutoff: DateTime<Utc>) -> AppResult<()> {
    for rider in state.redis.sweep_offline(cutoff.timestamp_millis()).await? {
        tracing::info!(%rider, "rider went offline");
        let event = json!({ "type": "offline" });
        state.redis.publish_rider(rider, &event).await;
    }
    Ok(())
}
