//! Who should be asked first. Pure; lower scores win, and the unit is metres.

use crate::types::OrderStatus;
use crate::{db::orders::ActiveOrder, settings::Batching, types::LatLng};

pub struct Candidate<'a> {
    pub distance_m: f64,
    /// Assigned orders plus open offers.
    pub load: i32,
    pub carrying: &'a [ActiveOrder],
}

/// Prefers the nearest idle rider, except when a busy one can take the order on the same trip.
///
/// Surge makes busy riders cheaper, so that they absorb demand idle riders cannot.
pub fn score(
    batching: &Batching,
    candidate: &Candidate<'_>,
    pickup: LatLng,
    dropoff: LatLng,
    surge: f64,
) -> f64 {
    let distance = candidate.distance_m;
    if !batching.enabled || candidate.load == 0 {
        return distance;
    }
    let same_trip = candidate.carrying.iter().any(|order| {
        order.status == OrderStatus::Ready
            && order.pickup().haversine_m(pickup) <= batching.max_pickup_gap_m
            && order.dropoff().haversine_m(dropoff) <= batching.max_dropoff_gap_m
    });
    if same_trip {
        distance * batching.compatible_factor / surge
    } else {
        distance + batching.busy_penalty_m / surge
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        settings::Settings,
        types::{OrderId, RiderId},
    };

    const KITCHEN: LatLng = LatLng::new(12.9716, 77.5946);

    fn order(status: OrderStatus, dropoff: LatLng) -> ActiveOrder {
        ActiveOrder {
            rider_id: RiderId::new(),
            id: OrderId::new(),
            status,
            pickup_lat: KITCHEN.lat,
            pickup_lng: KITCHEN.lng,
            dropoff_lat: dropoff.lat,
            dropoff_lng: dropoff.lng,
        }
    }

    fn rate(distance_m: f64, carrying: &[ActiveOrder], surge: f64) -> f64 {
        let batching = Settings::defaults().unwrap().batching;
        let candidate = Candidate {
            distance_m,
            load: i32::try_from(carrying.len()).unwrap(),
            carrying,
        };
        let dropoff = KITCHEN.offset_m(2_000.0, 0.0);
        score(&batching, &candidate, KITCHEN, dropoff, surge)
    }

    #[test]
    fn a_rider_on_the_same_trip_beats_a_nearer_idle_one() {
        let nearby = order(OrderStatus::Ready, KITCHEN.offset_m(2_500.0, 0.0));
        assert!(rate(1_200.0, &[nearby], 1.0) < rate(1_000.0, &[], 1.0));
    }

    #[test]
    fn a_rider_on_another_trip_loses_to_a_farther_idle_one() {
        let opposite = order(OrderStatus::Ready, KITCHEN.offset_m(-3_000.0, 0.0));
        assert!(rate(100.0, &[opposite], 1.0) > rate(1_000.0, &[], 1.0));
        // Already past the restaurant: same direction, but not the same trip.
        let on_the_way = order(OrderStatus::PickedUp, KITCHEN.offset_m(2_000.0, 0.0));
        assert!(rate(100.0, &[on_the_way], 1.0) > rate(1_000.0, &[], 1.0));
    }

    #[test]
    fn surge_brings_busy_riders_forward() {
        let opposite = [order(OrderStatus::Ready, KITCHEN.offset_m(-3_000.0, 0.0))];
        assert!(rate(100.0, &opposite, 2.0) < rate(1_000.0, &[], 2.0));
    }
}
