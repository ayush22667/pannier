//! The order lifecycle: which moves exist, who may make them, and what they cause.

use chrono::Utc;
use serde_json::json;

use super::delay;
use crate::{
    auth::AuthUser,
    db::{
        PgConn, offers,
        orders::{self, EventActor, EventKind, Order, SYSTEM},
    },
    errors::{ApiError, AppResult},
    settings::Settings,
    types::{OrderId, OrderStatus, PaymentStatus, Role},
};

#[derive(Debug, Clone, Copy)]
pub enum Actor {
    User(AuthUser),
    /// The service itself, for example accepting an order once it is paid.
    System,
}

impl Actor {
    pub const fn event(self) -> EventActor {
        match self {
            Self::User(user) => EventActor {
                id: Some(user.id),
                role: user.role.as_str(),
            },
            Self::System => SYSTEM,
        }
    }

    fn can_move(self, from: OrderStatus, to: OrderStatus) -> bool {
        match self {
            Self::User(user) => user.role.can_move(from, to),
            Self::System => to == OrderStatus::Accepted,
        }
    }

    /// Whether the actor is one who could have brought an order into this status.
    fn could_have_set(self, status: OrderStatus) -> bool {
        OrderStatus::ALL
            .iter()
            .any(|&from| from.can_transition_to(status) && self.can_move(from, status))
    }

    /// Whether the actor has any business with this order. A rider may address an order nobody
    /// is assigned to, and is then told about the conflict rather than refused.
    fn is_party(self, order: &Order) -> bool {
        let Self::User(user) = self else {
            return true;
        };
        match user.role {
            Role::Admin => true,
            Role::Customer => order.customer_id == user.id,
            Role::Restaurant => order.restaurant_id == user.id,
            Role::Rider => order.rider_id.is_none_or(|rider| rider == user.id),
        }
    }
}

pub struct Transition {
    pub order: Order,
    /// `false` when the order already had the requested status.
    pub changed: bool,
}

fn validate_transition(actor: Actor, order: &Order, to: OrderStatus) -> Result<(), ApiError> {
    let from = order.status;
    if !from.can_transition_to(to) {
        return Err(ApiError::OrderInvalidTransition { from, to });
    }
    if !actor.can_move(from, to) {
        return Err(ApiError::Forbidden);
    }
    match to {
        OrderStatus::Accepted if order.payment_status != PaymentStatus::Paid => {
            Err(ApiError::OrderPaymentRequired)
        }
        OrderStatus::PickedUp if order.rider_id.is_none() => Err(ApiError::OrderNoRiderAssigned),
        _ => Ok(()),
    }
}

/// Moves an order inside the caller's transaction, with all of the move's side effects.
///
/// Call [`super::orders::announce`] after committing.
pub async fn transition(
    settings: &Settings,
    conn: &mut PgConn,
    id: OrderId,
    to: OrderStatus,
    actor: Actor,
    reason: Option<&str>,
) -> AppResult<Transition> {
    let order = orders::lock(conn, id)
        .await?
        .ok_or(ApiError::OrderNotFound)?;
    let from = order.status;

    // Strangers are not told that the order exists.
    if !actor.is_party(&order) {
        return Err(ApiError::OrderNotFound.into());
    }
    // An accept by hand after the payment already accepted the order: the restaurant cannot
    // know which came first. No other status may be set twice; the lifecycle has no such move.
    if from == to && to == OrderStatus::Accepted && actor.could_have_set(to) {
        return Ok(Transition {
            order,
            changed: false,
        });
    }
    validate_transition(actor, &order, to)?;

    let mut order = orders::set_status(conn, id, from, to, actor.event().role, reason).await?;
    let mut data = json!({});
    if to == OrderStatus::Cancelled {
        offers::cancel_pending(conn, id).await?;
        data = json!({
            "reason": reason,
            "refund_required": order.payment_status == PaymentStatus::Paid,
        });
    }
    if to == OrderStatus::Delivered {
        let expired = offers::count_expired(conn, id).await?;
        let analysis = delay::classify(settings, &order, expired, None, Utc::now());
        if analysis.is_late {
            orders::set_delay(conn, id, analysis.reason, analysis.late_secs).await?;
            order.delay_reason = Some(analysis.reason);
        }
    }
    if to.is_terminal()
        && let Some(rider_id) = order.rider_id
    {
        offers::release_capacity(conn, rider_id).await?;
    }
    let kind = EventKind::StatusChanged { from, to };
    orders::insert_event(conn, id, kind, actor.event(), data).await?;
    Ok(Transition {
        order,
        changed: true,
    })
}
