//! Arrival estimates. Pure: positions and times in, seconds out.

use chrono::{DateTime, TimeDelta, Utc};

use super::routing::{Drive, EtaSource};
use crate::{
    db::orders::{ActiveOrder, Order},
    settings,
    types::{LatLng, OrderId, OrderStatus},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopKind {
    Pickup,
    Dropoff,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    pub order_id: OrderId,
    pub kind: StopKind,
    pub at: LatLng,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    pub seconds: i64,
    pub at: DateTime<Utc>,
    /// `None` when there was nothing left to drive.
    pub source: Option<EtaSource>,
}

/// Driving time guessed from the straight line between two points.
pub fn travel_secs(eta: &settings::Eta, from: LatLng, to: LatLng) -> f64 {
    from.haversine_m(to) * eta.road_factor / (eta.speed_kmph / 3.6)
}

/// The order in which a rider visits their stops: always the nearest one next, where a
/// dropoff becomes available once its pickup is done.
pub fn route(start: LatLng, orders: &[ActiveOrder]) -> Vec<Stop> {
    let mut open: Vec<(Stop, Option<Stop>)> = orders
        .iter()
        .map(|order| {
            let stop = |kind, at| Stop {
                order_id: order.id,
                kind,
                at,
            };
            let dropoff = stop(StopKind::Dropoff, order.dropoff());
            if order.status == OrderStatus::PickedUp {
                (dropoff, None)
            } else {
                (stop(StopKind::Pickup, order.pickup()), Some(dropoff))
            }
        })
        .collect();

    let mut stops = Vec::with_capacity(orders.len() * 2);
    let mut here = start;
    while let Some(nearest) = open
        .iter()
        .enumerate()
        .min_by(|(_, (a, _)), (_, (b, _))| {
            here.haversine_m(a.at).total_cmp(&here.haversine_m(b.at))
        })
        .map(|(index, _)| index)
    {
        let (stop, then) = open.swap_remove(nearest);
        here = stop.at;
        stops.push(stop);
        if let Some(dropoff) = then {
            open.push((dropoff, None));
        }
    }
    stops
}

/// What is left to do before an order arrives. How long the driving takes is asked separately.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Cooking, finding a rider and handing the food over.
    pub waiting_secs: f64,
    /// Where the driving starts, every stop on the way, and this order's dropoff. Empty once
    /// the order is delivered.
    pub points: Vec<LatLng>,
}

impl Plan {
    /// `None` once the order is cancelled, and while its rider cannot be located.
    ///
    /// `rider` is the assigned rider's current position, if they are online. `rider_orders` is
    /// everything they carry, including this order.
    pub fn new(
        eta: &settings::Eta,
        order: &Order,
        rider: Option<LatLng>,
        rider_orders: &[ActiveOrder],
        surge: f64,
        now: DateTime<Utc>,
    ) -> Option<Self> {
        let after = |waiting_secs: f64| Self {
            waiting_secs: waiting_secs + f64::from(eta.pickup_dwell_secs),
            points: vec![order.pickup(), order.dropoff()],
        };
        Some(match order.status {
            OrderStatus::Cancelled => return None,
            OrderStatus::Delivered => Self {
                waiting_secs: 0.0,
                points: Vec::new(),
            },
            OrderStatus::Placed => after(eta.prep_secs.into()),
            OrderStatus::Accepted => {
                let cooking_since = order.accepted_at.unwrap_or(now);
                let elapsed = (now - cooking_since).as_seconds_f64();
                after((f64::from(eta.prep_secs) - elapsed).max(60.0))
            }
            OrderStatus::Ready if order.rider_id.is_none() => {
                after(f64::from(eta.assign_buffer_secs) * surge)
            }
            OrderStatus::Ready | OrderStatus::PickedUp => {
                Self::along_route(eta, order, rider?, rider_orders)
            }
        })
    }

    fn along_route(
        eta: &settings::Eta,
        order: &Order,
        start: LatLng,
        rider_orders: &[ActiveOrder],
    ) -> Self {
        let mut plan = Self {
            waiting_secs: 0.0,
            points: vec![start],
        };
        for stop in route(start, rider_orders) {
            plan.points.push(stop.at);
            plan.waiting_secs += match stop.kind {
                StopKind::Pickup => f64::from(eta.pickup_dwell_secs),
                StopKind::Dropoff => f64::from(eta.dropoff_dwell_secs),
            };
            if stop.order_id == order.id && stop.kind == StopKind::Dropoff {
                return plan;
            }
        }
        // The rider's list was read just before this order joined it.
        Self {
            waiting_secs: eta.dropoff_dwell_secs.into(),
            points: vec![start, order.dropoff()],
        }
    }

    /// The arrival time, now that the drive through [`Self::points`] is known.
    pub fn arrival(&self, order: &Order, drive: &Drive, now: DateTime<Utc>) -> Estimate {
        #[allow(clippy::cast_possible_truncation)] // hours at most
        let seconds = (self.waiting_secs + drive.seconds()).ceil() as i64;
        Estimate {
            seconds,
            at: order
                .delivered_at
                .unwrap_or(now + TimeDelta::seconds(seconds)),
            source: (!self.points.is_empty()).then_some(drive.source),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CustomerId, RestaurantId, RiderId};

    const HOME: LatLng = LatLng::new(12.9716, 77.5946);

    fn carrying(status: OrderStatus, pickup: LatLng, dropoff: LatLng) -> ActiveOrder {
        ActiveOrder {
            rider_id: RiderId::new(),
            id: OrderId::new(),
            status,
            pickup_lat: pickup.lat,
            pickup_lng: pickup.lng,
            dropoff_lat: dropoff.lat,
            dropoff_lng: dropoff.lng,
        }
    }

    #[test]
    fn both_pickups_come_before_the_far_dropoff() {
        let kitchen = HOME.offset_m(200.0, 0.0);
        let first = carrying(OrderStatus::Ready, kitchen, HOME.offset_m(3_000.0, 0.0));
        let second = carrying(
            OrderStatus::Ready,
            HOME.offset_m(300.0, 0.0),
            HOME.offset_m(3_500.0, 0.0),
        );
        let stops = route(HOME, &[second.clone(), first.clone()]);
        let visited: Vec<_> = stops.iter().map(|s| (s.order_id, s.kind)).collect();
        assert_eq!(
            visited,
            [
                (first.id, StopKind::Pickup),
                (second.id, StopKind::Pickup),
                (first.id, StopKind::Dropoff),
                (second.id, StopKind::Dropoff),
            ]
        );
    }

    fn an_order(status: OrderStatus) -> Order {
        serde_json::from_value(serde_json::json!({
            "id": OrderId::new(), "customer_id": CustomerId::new(), "restaurant_id": RestaurantId::new(),
            "rider_id": RiderId::new(), "status": status, "payment_status": "PAID", "items": [],
            "total_cents": 0, "currency": "INR", "pickup_cell": "",
            "pickup_lat": HOME.lat, "pickup_lng": HOME.lng,
            "dropoff_lat": HOME.offset_m(3_000.0, 0.0).lat, "dropoff_lng": HOME.lng,
            "placed_at": "2026-01-01T00:00:00Z", "promised_at": "2026-01-01T00:30:00Z",
            "dispatch_round": 0, "version": 0,
        }))
        .unwrap()
    }

    fn estimate(
        eta: &settings::Eta,
        order: &Order,
        rider: Option<LatLng>,
        rider_orders: &[ActiveOrder],
        now: DateTime<Utc>,
    ) -> Option<Estimate> {
        let plan = Plan::new(eta, order, rider, rider_orders, 1.0, now)?;
        Some(plan.arrival(order, &Drive::straight_line(eta, &plan.points), now))
    }

    #[test]
    fn waiting_and_driving_add_up_over_every_stop_before_the_door() {
        let eta = settings::Settings::defaults().unwrap().eta;
        let order = an_order(OrderStatus::Ready);
        let mut ours = carrying(order.status, order.pickup(), order.dropoff());
        ours.id = order.id;
        let on_the_way = carrying(OrderStatus::PickedUp, HOME, HOME.offset_m(1_000.0, 0.0));
        let start = HOME.offset_m(-500.0, 0.0);
        let now = Utc::now();
        let plan = Plan::new(&eta, &order, Some(start), &[ours, on_the_way], 1.0, now).unwrap();
        assert_eq!(plan.points.len(), 4, "start, pickup, their door, our door");

        let drive = Drive {
            legs: vec![100.0, 200.0, 300.0],
            source: EtaSource::Road,
        };
        let arrival = plan.arrival(&order, &drive, now);
        let handovers = i64::from(eta.pickup_dwell_secs + 2 * eta.dropoff_dwell_secs);
        assert_eq!(arrival.seconds, 600 + handovers);
        assert_eq!(arrival.source, Some(EtaSource::Road));
    }

    #[test]
    fn eta_shrinks_as_the_rider_approaches_and_ends_at_zero() {
        let eta = settings::Settings::defaults().unwrap().eta;
        let order = an_order(OrderStatus::PickedUp);
        let now = Utc::now();
        let from = |north: f64| {
            let rider = Some(HOME.offset_m(north, 0.0));
            let mut carried = carrying(order.status, order.pickup(), order.dropoff());
            carried.id = order.id;
            estimate(&eta, &order, rider, &[carried], now).map(|e| e.seconds)
        };
        let seconds: Vec<_> = [0.0, 1_000.0, 2_000.0, 3_000.0].map(from).to_vec();
        assert!(
            seconds.windows(2).all(|pair| pair[0] > pair[1]),
            "{seconds:?}"
        );
        assert_eq!(seconds[3], Some(i64::from(eta.dropoff_dwell_secs)));

        let at = |status| estimate(&eta, &an_order(status), None, &[], now);
        // Nobody knows where the rider is, so nobody knows when they arrive.
        assert_eq!(at(OrderStatus::PickedUp), None);
        assert_eq!(at(OrderStatus::Ready), None);
        assert_eq!(at(OrderStatus::Delivered).map(|e| e.seconds), Some(0));
        assert_eq!(at(OrderStatus::Cancelled), None);
    }

    #[test]
    fn a_picked_up_order_has_only_a_dropoff() {
        let order = carrying(OrderStatus::PickedUp, HOME, HOME.offset_m(500.0, 0.0));
        let stops = route(HOME, std::slice::from_ref(&order));
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].kind, StopKind::Dropoff);
    }
}
