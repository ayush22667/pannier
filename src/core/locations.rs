use chrono::{DateTime, Utc};

use super::{
    eta::{self, Stop},
    tracking,
};
use crate::{
    db::{accounts, orders},
    errors::{ApiError, AppResult},
    redis::Presence,
    state::AppState,
    types::{LatLng, OrderId, RiderId},
};

/// Records a position report. Touches Redis only: this is the hottest write path.
pub async fn ping(state: &AppState, rider: RiderId, at: LatLng) -> AppResult<DateTime<Utc>> {
    let now = Utc::now();
    state.redis.record_ping(rider, at, now).await?;
    Ok(now)
}

pub struct RiderProfile {
    pub capacity: i32,
    pub active_load: i32,
    pub presence: Option<Presence>,
    pub online: bool,
    pub active_orders: Vec<OrderId>,
    pub route: Vec<Stop>,
}

pub async fn profile(state: &AppState, id: RiderId) -> AppResult<RiderProfile> {
    let mut conn = state.db.conn().await?;
    let rider = accounts::rider(&mut conn, id)
        .await?
        .ok_or(ApiError::RiderNotFound)?;
    let carrying = orders::active_for_riders(&mut conn, &[id]).await?;
    drop(conn);
    let presence = tracking::presence(state, id).await;
    let start = presence
        .map(|p| p.position)
        .or_else(|| carrying.first().map(orders::ActiveOrder::pickup));
    let offline_after = state.settings.location.offline_after();
    Ok(RiderProfile {
        capacity: rider.capacity,
        active_load: rider.active_load,
        online: presence.is_some_and(|p| p.is_online(offline_after, Utc::now())),
        presence,
        route: start.map_or_else(Vec::new, |start| eta::route(start, &carrying)),
        active_orders: carrying.iter().map(|order| order.id).collect(),
    })
}
