//! Demand against supply around a pickup point.

use chrono::Utc;

use crate::{db::orders, errors::AppResult, state::AppState, types::LatLng};

const SUPPLY_SAMPLE: u32 = 200;

#[derive(Debug, Clone, Copy)]
pub struct Reading {
    /// `READY` orders without a rider in the cell.
    pub demand: i64,
    /// Online riders within the dispatch radius, at least 1.
    pub supply: i64,
    pub multiplier: f64,
}

/// Grid cell of a pickup point, stored on the order so demand is one indexed count.
#[allow(clippy::cast_possible_truncation)] // coordinates are validated
pub fn cell(at: LatLng, cell_deg: f64) -> String {
    let index = |degrees: f64| (degrees / cell_deg).floor() as i64;
    format!("{}:{}", index(at.lat), index(at.lng))
}

pub async fn measure(state: &AppState, cell: &str, near: LatLng) -> AppResult<Reading> {
    let settings = &state.settings;
    let demand = orders::count_unassigned_in_cell(&mut *state.db.conn().await?, cell).await?;
    let nearby = state
        .redis
        .nearby_online(
            near,
            settings.dispatch.radius_m,
            SUPPLY_SAMPLE,
            Utc::now(),
            settings.location.offline_after(),
        )
        .await?;
    let supply = i64::try_from(nearby.riders.len())
        .unwrap_or(i64::MAX)
        .max(1);
    #[allow(clippy::cast_precision_loss)]
    let multiplier = (demand as f64 / supply as f64).clamp(1.0, settings.surge.max_multiplier);
    Ok(Reading {
        demand,
        supply,
        multiplier,
    })
}

/// Current multiplier, from the cache when it is fresh.
///
/// Surge only tunes ETA and matching, so any failure reads as "no surge".
pub async fn multiplier(state: &AppState, cell: &str, near: LatLng) -> f64 {
    if !state.settings.surge.enabled {
        return 1.0;
    }
    let cached_or_measured = async {
        if let Some(cached) = state.redis.cached_surge(cell).await? {
            return Ok(cached);
        }
        // Boxed: this rare path would otherwise dominate the size of every caller's future.
        let reading = Box::pin(measure(state, cell, near)).await?;
        let ttl = state.settings.surge.cache_ttl_secs;
        state
            .redis
            .cache_surge(cell, reading.multiplier, ttl)
            .await?;
        AppResult::Ok(reading.multiplier)
    };
    cached_or_measured.await.unwrap_or_else(|error| {
        tracing::warn!(?error, cell, "surge unavailable, assuming none");
        1.0
    })
}
