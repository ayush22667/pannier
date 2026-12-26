//! Why an order is late. Pure: the same answer for support, operations and the stored record.

use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{
    db::orders::Order,
    settings::Settings,
    types::{DelayReason, OrderStatus},
};

/// Seconds spent in each stage so far; `null` for a stage not reached.
#[derive(Debug, Clone, Copy, Default, Serialize, ToSchema)]
pub struct StageSeconds {
    pub payment: Option<i64>,
    pub accept: Option<i64>,
    pub preparation: Option<i64>,
    pub assignment: Option<i64>,
    pub pickup: Option<i64>,
    pub transit: Option<i64>,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
pub struct DelayAnalysis {
    pub is_late: bool,
    /// Past the promised time; 0 when on time.
    pub late_secs: i64,
    pub reason: DelayReason,
    pub stage_secs: StageSeconds,
}

/// Blames the stage that ran furthest over its allowance.
///
/// `rider_online` is `None` when presence is unknown or beside the point.
pub fn classify(
    settings: &Settings,
    order: &Order,
    expired_offers: i64,
    rider_online: Option<bool>,
    now: DateTime<Utc>,
) -> DelayAnalysis {
    let end = order.delivered_at.or(order.cancelled_at).unwrap_or(now);
    let spent = |from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>| {
        from.map(|from| (to.unwrap_or(end) - from).num_seconds().max(0))
    };
    let stage_secs = StageSeconds {
        payment: spent(Some(order.placed_at), order.paid_at),
        accept: spent(order.paid_at, order.accepted_at),
        preparation: spent(order.accepted_at, order.ready_at),
        assignment: spent(order.ready_at, order.assigned_at),
        pickup: spent(order.assigned_at, order.picked_up_at),
        transit: spent(order.picked_up_at, order.delivered_at),
    };

    let late_secs = (end - order.promised_at).num_seconds().max(0);
    if late_secs == 0 || order.status == OrderStatus::Cancelled {
        return DelayAnalysis {
            is_late: false,
            late_secs: 0,
            reason: DelayReason::None,
            stage_secs,
        };
    }

    let (sla, eta) = (&settings.delay, &settings.eta);
    let nobody_took_it = if expired_offers > 0 {
        DelayReason::RiderOfferTimeouts
    } else {
        DelayReason::NoRiderAvailable
    };
    // The ride as it was timed for the promise: what is left of it after the other stages.
    let promised = (order.promised_at - order.placed_at).as_seconds_f64();
    let ride = (promised - f64::from(eta.prep_secs + eta.pickup_dwell_secs)).max(0.0);
    let transit = ride * sla.transit_grace + f64::from(eta.dropoff_dwell_secs);
    let stages = [
        (
            DelayReason::PaymentDelay,
            stage_secs.payment,
            f64::from(sla.payment_sla_secs),
        ),
        (
            DelayReason::RestaurantAcceptDelay,
            stage_secs.accept,
            f64::from(sla.accept_sla_secs),
        ),
        (
            DelayReason::RestaurantPrepDelay,
            stage_secs.preparation,
            f64::from(eta.prep_secs) * sla.prep_grace,
        ),
        (
            nobody_took_it,
            stage_secs.assignment,
            f64::from(sla.assign_sla_secs),
        ),
        (
            DelayReason::RiderPickupDelay,
            stage_secs.pickup,
            f64::from(sla.pickup_sla_secs),
        ),
        (DelayReason::RiderTransitDelay, stage_secs.transit, transit),
    ];
    #[allow(clippy::cast_precision_loss)]
    let worst = stages
        .into_iter()
        .filter_map(|(reason, spent, allowed)| Some((reason, spent? as f64 - allowed)))
        .filter(|(_, overrun)| *overrun > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(DelayReason::Unknown, |(reason, _)| reason);

    let lost_rider =
        order.rider_id.is_some() && order.delivered_at.is_none() && rider_online == Some(false);
    DelayAnalysis {
        is_late: true,
        late_secs,
        reason: if lost_rider {
            DelayReason::RiderUnreachable
        } else {
            worst
        },
        stage_secs,
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use serde_json::{Value, json};

    use super::*;
    use crate::types::{CustomerId, OrderId, RestaurantId, RiderId};

    /// Builds an order from stage times in minutes after placement; now is minute 60, and
    /// delivery was promised at minute 20.
    fn reason_at(stages: Value, expired: i64, online: Option<bool>) -> DelayReason {
        let placed = Utc::now() - TimeDelta::minutes(60);
        let minute = |m: i64| placed + TimeDelta::minutes(m);
        let mut order = json!({
            "id": OrderId::new(), "customer_id": CustomerId::new(), "restaurant_id": RestaurantId::new(),
            "rider_id": stages.get("assigned_at").map(|_| RiderId::new()),
            "status": "READY", "payment_status": "PAID", "items": [],
            "total_cents": 0, "currency": "INR", "pickup_cell": "",
            "pickup_lat": 12.97, "pickup_lng": 77.59, "dropoff_lat": 12.98, "dropoff_lng": 77.59,
            "placed_at": placed, "promised_at": minute(20), "dispatch_round": 0, "version": 0,
        });
        for (stage, at) in stages.as_object().unwrap() {
            order[stage] = json!(minute(at.as_i64().unwrap()));
        }
        let order: Order = serde_json::from_value(order).unwrap();
        let settings = Settings::defaults().unwrap();
        let analysis = classify(&settings, &order, expired, online, minute(60));
        assert_eq!(analysis.is_late, analysis.reason != DelayReason::None);
        analysis.reason
    }

    #[test]
    fn the_worst_stage_is_blamed() {
        use DelayReason::{
            NoRiderAvailable, None as OnTime, PaymentDelay, RestaurantAcceptDelay,
            RestaurantPrepDelay, RiderOfferTimeouts, RiderPickupDelay, RiderTransitDelay,
            RiderUnreachable, Unknown,
        };
        let to_ready = json!({"paid_at": 1, "accepted_at": 1, "ready_at": 10});
        let to_pickup = json!({"paid_at": 1, "accepted_at": 1, "ready_at": 10, "assigned_at": 11});
        let to_transit = json!({
            "paid_at": 1, "accepted_at": 1, "ready_at": 10, "assigned_at": 11, "picked_up_at": 15
        });
        let mut delivered_on_time = to_transit.clone();
        delivered_on_time["delivered_at"] = json!(19);
        // Every stage within its own allowance, and still late in total.
        let slow_all_over = json!({
            "paid_at": 2, "accepted_at": 4, "ready_at": 16, "assigned_at": 18,
            "picked_up_at": 19, "delivered_at": 21
        });

        let cases = [
            (json!({}), 0, None, PaymentDelay),
            (json!({"paid_at": 1}), 0, None, RestaurantAcceptDelay),
            (
                json!({"paid_at": 1, "accepted_at": 1}),
                0,
                None,
                RestaurantPrepDelay,
            ),
            (to_ready.clone(), 0, None, NoRiderAvailable),
            (to_ready, 2, None, RiderOfferTimeouts),
            (to_pickup.clone(), 0, Some(true), RiderPickupDelay),
            (to_pickup, 0, Some(false), RiderUnreachable),
            (to_transit, 0, Some(true), RiderTransitDelay),
            (delivered_on_time, 0, None, OnTime),
            (slow_all_over, 0, None, Unknown),
        ];
        for (stages, expired, online, expected) in cases {
            assert_eq!(
                reason_at(stages.clone(), expired, online),
                expected,
                "{stages}"
            );
        }
    }
}
