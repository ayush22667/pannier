//! Every sentence support says about an order, written from its live data.

use super::{
    Intent,
    tools::{Facts, TrackingFacts},
};
use crate::types::{DelayReason, OrderStatus};

/// The answer to `intent`, stating the order's real status token and no other.
pub fn write(intent: Intent, facts: &Facts) -> String {
    let order = &facts.get_order_status;
    let id = order.order_id.to_string();
    let short = id.get(id.len() - 8..).unwrap_or(&id);
    let opening = format!("Your order {short} is {}.", order.status);
    let mut sentences = vec![opening, stage(facts).to_owned()];
    if intent == Intent::Other {
        sentences.insert(
            0,
            "I can only help with an order's status, arrival time and delays.".to_owned(),
        );
    }
    sentences.extend(progress(facts));
    if intent == Intent::WhyIsItLate {
        sentences.extend(lateness(facts));
    }
    sentences.join(" ")
}

/// Whether tracking was looked up and found the rider silent.
const fn lost_contact(facts: &Facts) -> bool {
    matches!(
        &facts.get_order_tracking,
        Some(TrackingFacts {
            rider_online: Some(false),
            ..
        })
    )
}

const fn stage(facts: &Facts) -> &'static str {
    let order = &facts.get_order_status;
    let lost_contact = lost_contact(facts);
    match order.status {
        OrderStatus::Ready if lost_contact => {
            "We have lost contact with the rider, and will find another if they do not return."
        }
        OrderStatus::PickedUp if lost_contact => {
            "The rider has your food, but we have lost contact with them."
        }
        OrderStatus::Placed => "We are waiting for the payment to be confirmed.",
        OrderStatus::Accepted => "The restaurant is preparing it.",
        OrderStatus::Ready if order.rider_assigned => "The rider is on the way to the restaurant.",
        OrderStatus::Ready => "The food is waiting while we find a rider.",
        OrderStatus::PickedUp => "The rider has your food and is on the way to you.",
        OrderStatus::Delivered => "It has reached you.",
        OrderStatus::Cancelled => "It will not be delivered.",
    }
}

fn progress(facts: &Facts) -> Option<String> {
    let status = facts.get_order_status.status;
    let tracking = facts.get_order_tracking.as_ref()?;
    // Without a current position, an arrival time would be a guess.
    if status.is_terminal() || lost_contact(facts) {
        return None;
    }
    let minutes = minutes_up(tracking.eta_seconds?);
    let distance = if status == OrderStatus::PickedUp {
        tracking.distance_to_dropoff_m.map(|m| (m, "you"))
    } else {
        tracking.distance_to_pickup_m.map(|m| (m, "the restaurant"))
    };
    Some(match distance {
        #[allow(clippy::cast_precision_loss)]
        Some((metres, place)) if facts.get_order_status.rider_assigned => format!(
            "The rider is {:.1} km from {place}; expected arrival in about {minutes} min.",
            metres as f64 / 1000.0
        ),
        _ => format!("Expected arrival in about {minutes} min."),
    })
}

/// `None` when the delay was not looked up.
fn lateness(facts: &Facts) -> Option<String> {
    let delay = facts.get_delay_analysis.as_ref()?;
    let delivered = facts.get_order_status.status == OrderStatus::Delivered;
    let promised_at = facts.get_order_status.promised_at;
    let promised = promised_at.format("%H:%M");
    let expected_at = facts.get_order_tracking.as_ref().and_then(|t| t.eta_at);
    Some(match (delay.is_late, delivered) {
        (true, true) => format!(
            "It arrived {} min after the promised time; main cause: {}.",
            minutes_up(delay.late_secs),
            cause(delay.reason)
        ),
        (true, false) => format!(
            "It is {} min past the promised time; main cause: {}.",
            minutes_up(delay.late_secs),
            cause(delay.reason)
        ),
        (false, _) if facts.get_order_status.status == OrderStatus::Cancelled => {
            "A cancelled order has no delivery time.".to_owned()
        }
        (false, true) => format!("It arrived on time; it was promised by {promised} UTC."),
        (false, false) => match expected_at.map(|at| (at - promised_at).num_minutes()) {
            None => format!("It was promised by {promised} UTC."),
            Some(overrun) if overrun > 0 => format!(
                "It is not late yet, but is expected about {overrun} min after the promised {promised} UTC."
            ),
            Some(_) => format!("It is on time; promised by {promised} UTC."),
        },
    })
}

const fn cause(reason: DelayReason) -> &'static str {
    match reason {
        DelayReason::None | DelayReason::Unknown => "several small delays along the way",
        DelayReason::PaymentDelay => "the payment took long to be confirmed",
        DelayReason::RestaurantAcceptDelay => "the restaurant took long to accept the order",
        DelayReason::RestaurantPrepDelay => "the restaurant needed longer to prepare the food",
        DelayReason::NoRiderAvailable => "no rider was available nearby",
        DelayReason::RiderOfferTimeouts => "the riders we asked did not respond in time",
        DelayReason::RiderPickupDelay => "the rider took long to reach the restaurant",
        DelayReason::RiderTransitDelay => "the ride to you is taking longer than usual",
        DelayReason::RiderUnreachable => "we lost contact with the rider",
    }
}

const fn minutes_up(seconds: i64) -> i64 {
    let minutes = (seconds + 59) / 60;
    if minutes < 1 { 1 } else { minutes }
}
