use std::collections::BTreeMap;

use axum::{Json, extract::State};
use chrono::{DateTime, Utc};
use futures::future::join_all;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use validator::Validate;

use super::extract::ValidatedQuery;
use crate::{
    auth::AuthUser,
    core::{delay, surge, tracking},
    db::orders,
    errors::{AppError, ErrorResponse},
    state::AppState,
    types::{DelayReason, LatLng, OrderId, OrderStatus, Role},
};

const MAX_LISTED: u32 = 200;

#[derive(Deserialize, Validate)]
pub struct DelaysQuery {
    since: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct LateOrder {
    order_id: OrderId,
    status: OrderStatus,
    late_secs: i64,
    reason: DelayReason,
}

#[derive(Serialize, ToSchema)]
pub struct DelayReport {
    /// Orders delivered since `since`, by delay reason. `NONE` counts the on-time ones.
    #[schema(value_type = BTreeMap<String, i64>, example = json!({"NONE": 180, "NO_RIDER_AVAILABLE": 6}))]
    by_reason: BTreeMap<&'static str, i64>,
    /// Unfinished orders past their promised time, most overdue first, at most 200.
    late_active: Vec<LateOrder>,
}

/// Where deliveries lose time.
#[utoipa::path(get, path = "/api/admin/delays", tag = "admin", security(("bearer" = [])),
    params(("since" = DateTime<Utc>, Query, description = "RFC 3339", example = "2026-01-01T00:00:00Z")),
    responses(
        (status = 200, body = DelayReport),
        (status = 400, description = "`VALIDATION_FAILED`", body = ErrorResponse),
        (status = 403, body = ErrorResponse),
    ))]
pub async fn delays(
    State(state): State<AppState>,
    caller: AuthUser,
    ValidatedQuery(query): ValidatedQuery<DelaysQuery>,
) -> Result<Json<DelayReport>, AppError> {
    caller.require(Role::Admin)?;
    let now = Utc::now();
    let since = query.since;
    let mut conn = state.db.conn().await?;
    let by_reason = orders::delivered_by_delay(&mut conn, since).await?;
    let overdue = orders::overdue(&mut conn, MAX_LISTED).await?;
    drop(conn);
    let offline_after = state.settings.location.offline_after();
    let late_active = join_all(overdue.into_iter().map(async |(order, expired)| {
        let online = match order.rider_id {
            Some(id) => Some(
                tracking::presence(&state, id)
                    .await
                    .is_some_and(|p| p.is_online(offline_after, now)),
            ),
            None => None,
        };
        let analysis = delay::classify(&state.settings, &order, expired, online, now);
        LateOrder {
            order_id: order.id,
            status: order.status,
            late_secs: analysis.late_secs,
            reason: analysis.reason,
        }
    }))
    .await;
    Ok(Json(DelayReport {
        by_reason: by_reason
            .into_iter()
            .map(|(reason, count)| (reason.as_str(), count))
            .collect(),
        late_active,
    }))
}

#[derive(Serialize, ToSchema)]
pub struct SurgeView {
    /// Grid cell of the point.
    #[schema(example = "648:3879")]
    cell: String,
    /// `READY` orders without a rider in the cell.
    demand: i64,
    /// Online riders within the dispatch radius, at least 1.
    supply: i64,
    #[schema(example = 1.0)]
    multiplier: f64,
}

/// Demand against supply around a point, measured now.
#[utoipa::path(get, path = "/api/admin/surge", tag = "admin", security(("bearer" = [])),
    params(("lat" = f64, Query, example = 12.9716), ("lng" = f64, Query, example = 77.5946)),
    responses(
        (status = 200, body = SurgeView),
        (status = 400, description = "`VALIDATION_FAILED`", body = ErrorResponse),
        (status = 403, body = ErrorResponse),
    ))]
pub async fn surge(
    State(state): State<AppState>,
    caller: AuthUser,
    ValidatedQuery(at): ValidatedQuery<LatLng>,
) -> Result<Json<SurgeView>, AppError> {
    caller.require(Role::Admin)?;
    let settings = &state.settings.surge;
    let cell = surge::cell(at, settings.cell_deg);
    let reading = surge::measure(&state, &cell, at).await?;
    Ok(Json(SurgeView {
        cell,
        demand: reading.demand,
        supply: reading.supply,
        multiplier: if settings.enabled {
            reading.multiplier
        } else {
            1.0
        },
    }))
}
