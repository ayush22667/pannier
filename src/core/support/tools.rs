//! What support can look up, always with the caller's own permissions.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    auth::AuthUser,
    core::{
        delay::{self, StageSeconds},
        orders::load_readable,
        tracking::{self, Live},
    },
    db::{offers, orders::Order},
    errors::AppResult,
    state::AppState,
    types::{DelayReason, LatLng, Money, OrderId, OrderStatus, PaymentStatus},
};

pub const GET_ORDER_STATUS: &str = "get_order_status";
pub const GET_ORDER_TRACKING: &str = "get_order_tracking";
pub const GET_DELAY_ANALYSIS: &str = "get_delay_analysis";
pub const UNSUPPORTED_QUESTION: &str = "unsupported_question";

/// Every tool the model is offered.
pub const ALL: [&str; 4] = [
    GET_ORDER_STATUS,
    GET_ORDER_TRACKING,
    GET_DELAY_ANALYSIS,
    UNSUPPORTED_QUESTION,
];

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct StatusFacts {
    pub order_id: OrderId,
    pub status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub total: Money,
    pub rider_assigned: bool,
    pub placed_at: DateTime<Utc>,
    pub promised_at: DateTime<Utc>,
    pub paid_at: Option<DateTime<Utc>>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub ready_at: Option<DateTime<Utc>>,
    pub assigned_at: Option<DateTime<Utc>>,
    pub picked_up_at: Option<DateTime<Utc>>,
    pub delivered_at: Option<DateTime<Utc>>,
    pub cancelled_at: Option<DateTime<Utc>>,
}

impl From<&Order> for StatusFacts {
    fn from(order: &Order) -> Self {
        Self {
            order_id: order.id,
            status: order.status,
            payment_status: order.payment_status,
            total: order.total(),
            rider_assigned: order.rider_id.is_some(),
            placed_at: order.placed_at,
            promised_at: order.promised_at,
            paid_at: order.paid_at,
            accepted_at: order.accepted_at,
            ready_at: order.ready_at,
            assigned_at: order.assigned_at,
            picked_up_at: order.picked_up_at,
            delivered_at: order.delivered_at,
            cancelled_at: order.cancelled_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TrackingFacts {
    pub order_id: OrderId,
    pub rider_location: Option<LatLng>,
    pub location_age_seconds: Option<i64>,
    /// `null` while no rider is assigned.
    pub rider_online: Option<bool>,
    pub distance_to_pickup_m: Option<i64>,
    pub distance_to_dropoff_m: Option<i64>,
    pub eta_seconds: Option<i64>,
    pub eta_at: Option<DateTime<Utc>>,
    pub promised_at: DateTime<Utc>,
}

async fn tracking_facts(state: &AppState, order: &Order) -> AppResult<TrackingFacts> {
    let now = Utc::now();
    let live = Live::load(state, order).await?;
    let eta = live.estimate(state, order, now).await;
    let assigned = order.rider_id.is_some() && !order.status.is_terminal();
    let offline_after = state.settings.location.offline_after();
    #[allow(clippy::cast_possible_truncation)]
    let metres_to = |place: LatLng| {
        live.presence
            .map(|p| p.position.haversine_m(place).round() as i64)
    };
    Ok(TrackingFacts {
        order_id: order.id,
        rider_location: live.presence.map(|p| p.position),
        location_age_seconds: live
            .presence
            .map(|p| (now - p.seen_at).num_seconds().max(0)),
        rider_online: assigned.then(|| {
            live.presence
                .is_some_and(|p| p.is_online(offline_after, now))
        }),
        distance_to_pickup_m: metres_to(order.pickup()),
        distance_to_dropoff_m: metres_to(order.dropoff()),
        eta_seconds: eta.map(|e| e.seconds),
        eta_at: eta.map(|e| e.at),
        promised_at: order.promised_at,
    })
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DelayFacts {
    pub order_id: OrderId,
    pub is_late: bool,
    pub late_secs: i64,
    pub reason: DelayReason,
    pub stage_secs: StageSeconds,
    /// The observations behind `reason`, in words.
    pub evidence: Vec<String>,
}

async fn delay_facts(state: &AppState, order: &Order) -> AppResult<DelayFacts> {
    let now = Utc::now();
    let expired = offers::count_expired(&mut *state.db.conn().await?, order.id).await?;
    let online = match order.rider_id.filter(|_| !order.status.is_terminal()) {
        Some(rider_id) => Some(
            tracking::presence(state, rider_id)
                .await
                .is_some_and(|p| p.is_online(state.settings.location.offline_after(), now)),
        ),
        None => None,
    };
    let analysis = delay::classify(&state.settings, order, expired, online, now);

    let stages = analysis.stage_secs;
    let mut evidence: Vec<String> = [
        ("waiting for payment", stages.payment),
        ("waiting for the restaurant to accept", stages.accept),
        ("in preparation", stages.preparation),
        ("looking for a rider", stages.assignment),
        ("rider heading to the restaurant", stages.pickup),
        ("on the way to the customer", stages.transit),
    ]
    .into_iter()
    .filter_map(|(what, secs)| {
        let minutes = secs? / 60;
        (minutes > 0).then(|| format!("{minutes} min {what}"))
    })
    .collect();
    if expired > 0 {
        evidence.push(format!("{expired} rider(s) did not answer the offer"));
    }
    if online == Some(false) {
        evidence.push("the assigned rider stopped sharing their location".to_owned());
    }
    Ok(DelayFacts {
        order_id: order.id,
        is_late: analysis.is_late,
        late_secs: analysis.late_secs,
        reason: analysis.reason,
        stage_secs: stages,
        evidence,
    })
}

/// What the lookups that ran found out about one order.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Facts {
    /// Always there: every answer states the order's status, and reading the order is also
    /// how the caller's right to ask about it is checked.
    pub get_order_status: StatusFacts,
    /// `null` unless this lookup was asked for.
    pub get_order_tracking: Option<TrackingFacts>,
    /// `null` unless this lookup was asked for.
    pub get_delay_analysis: Option<DelayFacts>,
}

/// Runs the lookups named in `wanted`, and no others, with the caller's permissions.
pub async fn run(
    state: &AppState,
    caller: AuthUser,
    id: OrderId,
    wanted: &[&str],
) -> AppResult<Facts> {
    let order = load_readable(state, caller, id).await?;
    let wants = |tool: &str| wanted.contains(&tool);
    let tracking = async {
        if wants(GET_ORDER_TRACKING) {
            tracking_facts(state, &order).await.map(Some)
        } else {
            Ok(None)
        }
    };
    let delay = async {
        if wants(GET_DELAY_ANALYSIS) {
            delay_facts(state, &order).await.map(Some)
        } else {
            Ok(None)
        }
    };
    let (tracking, delay) = tokio::try_join!(Box::pin(tracking), Box::pin(delay))?;
    Ok(Facts {
        get_order_status: StatusFacts::from(&order),
        get_order_tracking: tracking,
        get_delay_analysis: delay,
    })
}

/// What the model may choose from.
///
/// The tools take no arguments: which order is meant, and whether the caller may see it, is
/// settled before the model is asked.
pub fn definitions() -> Value {
    let tool = |name: &str, description: &str| json!({"name": name, "description": description});
    json!([
        tool(
            GET_ORDER_STATUS,
            "The customer asks what state the order is in."
        ),
        tool(
            GET_ORDER_TRACKING,
            "The customer asks where the order or the rider is, or when it will arrive."
        ),
        tool(
            GET_DELAY_ANALYSIS,
            "The customer asks why the order is late or slow, or whether it will be late."
        ),
        tool(
            UNSUPPORTED_QUESTION,
            "None of the other tools can answer the question."
        ),
    ])
}
