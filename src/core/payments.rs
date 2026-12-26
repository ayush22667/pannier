use diesel_async::AsyncConnection;
use hmac::{Hmac, KeyInit, Mac};
use secrecy::ExposeSecret;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;

use super::{
    orders::{OrderChange, announce},
    state_machine::{self, Actor},
};
use crate::{
    db::{
        PgConn,
        orders::{self, EventKind, Order, SYSTEM},
        payments::{self, Payment},
    },
    errors::{ApiError, AppError, AppResult},
    settings::Settings,
    state::AppState,
    types::{Money, OrderId, OrderStatus, PaymentStatus},
};

/// Checks `t=<unix seconds>,v1=<hex>[,v1=<hex>…]` over `"{t}.{raw body}"`.
///
/// Several `v1` values are allowed so the provider can rotate its secret. How old `t` is does
/// not matter: an event sent again is recognised by its id.
pub fn verify_signature(secret: &[u8], header: Option<&str>, body: &[u8]) -> Result<(), ApiError> {
    const MALFORMED: ApiError = ApiError::WebhookSignatureHeaderInvalid;

    let mut timestamp = None;
    let mut signatures = Vec::new();
    for part in header.ok_or(MALFORMED)?.split(',') {
        match part.trim().split_once('=').ok_or(MALFORMED)? {
            ("t", value) => {
                if timestamp.replace(value).is_some() {
                    return Err(MALFORMED);
                }
            }
            ("v1", value) => signatures.push(hex::decode(value).map_err(|_| MALFORMED)?),
            // Schemes added later by the provider.
            _ => {}
        }
    }
    let timestamp = timestamp
        .filter(|t| t.bytes().all(|b| b.is_ascii_digit()))
        .ok_or(MALFORMED)?;
    if timestamp.is_empty() || signatures.is_empty() {
        return Err(MALFORMED);
    }

    let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| ApiError::Internal)?;
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    // `verify_slice` compares in constant time.
    if signatures
        .iter()
        .any(|signature| mac.clone().verify_slice(signature).is_ok())
    {
        Ok(())
    } else {
        Err(ApiError::WebhookSignatureInvalid)
    }
}

pub fn authenticate(state: &AppState, header: Option<&str>, body: &[u8]) -> Result<(), ApiError> {
    let settings = &state.settings.payments;
    verify_signature(
        settings.webhook_secret.expose_secret().as_bytes(),
        header,
        body,
    )
}

pub struct ProviderEvent {
    pub id: String,
    pub kind: String,
    pub data: Value,
}

#[derive(Deserialize)]
struct PaymentData {
    order_id: String,
    amount: Option<Money>,
}

/// Applies an authenticated provider event exactly once. Returns `true` for a duplicate.
///
/// The event id is claimed in the same transaction as its effects, so a delivery that fails
/// leaves no trace and a corrected retry is processed.
pub async fn handle_event(state: &AppState, event: ProviderEvent) -> AppResult<bool> {
    let (duplicate, changed) = state
        .db
        .conn()
        .await?
        .transaction(async |conn| {
            let payload = json!({ "id": event.id, "type": event.kind, "data": event.data });
            if !payments::claim_event(conn, &event.id, &event.kind, &payload).await? {
                return Ok((true, None));
            }

            let applied = match event.kind.as_str() {
                "payment.succeeded" => {
                    let (order_id, amount) = payment(&event)?;
                    Some(succeeded(&state.settings, conn, order_id, amount, &event.id).await?)
                }
                "payment.failed" => {
                    let (order_id, amount) = payment(&event)?;
                    Some(failed(conn, order_id, amount, &event.id).await?)
                }
                _ => None,
            };
            let (order_id, changed) = match applied {
                Some((order_id, changed)) => (Some(order_id), changed),
                None => (None, None),
            };
            let outcome = if changed.is_some() {
                "PROCESSED"
            } else {
                "IGNORED"
            };
            payments::finish_event(conn, &event.id, order_id, outcome).await?;
            Ok::<_, AppError>((false, changed))
        })
        .await
        .map_err(AppError::into_report)?;

    if let Some(order) = changed {
        announce(state, OrderChange::Status, &order).await;
    }
    Ok(duplicate)
}

fn payment(event: &ProviderEvent) -> Result<(OrderId, Money), ApiError> {
    let data = PaymentData::deserialize(&event.data)
        .map_err(|error| ApiError::field("data", error.to_string()))?;
    let amount = data
        .amount
        .ok_or_else(|| ApiError::field("data.amount", "is required"))?;
    let order_id = data.order_id.parse().map_err(|_| ApiError::OrderNotFound)?;
    Ok((order_id, amount))
}

/// The order the event names, and its new state if the event changed it.
type Applied = (OrderId, Option<Order>);

async fn succeeded(
    settings: &Settings,
    conn: &mut PgConn,
    order_id: OrderId,
    amount: Money,
    event_id: &str,
) -> AppResult<Applied> {
    let order = orders::lock(conn, order_id)
        .await?
        .ok_or(ApiError::OrderNotFound)?;
    if amount != order.total() {
        return Err(ApiError::PaymentAmountMismatch.into());
    }
    if order.payment_status == PaymentStatus::Paid {
        return Ok((order_id, None));
    }
    let order = orders::set_payment_status(conn, order_id, PaymentStatus::Paid).await?;
    let payment = Payment {
        order_id,
        status: "SUCCEEDED",
        amount_cents: amount,
        provider_event_id: event_id,
    };
    payments::upsert(conn, &payment).await?;
    let data = json!({
        "event_id": event_id,
        "amount": amount,
        "refund_required": order.status == OrderStatus::Cancelled,
    });
    orders::insert_event(conn, order_id, EventKind::PaymentSucceeded, SYSTEM, data).await?;

    if settings.payments.auto_accept && order.status == OrderStatus::Placed {
        let accepted = state_machine::transition(
            settings,
            conn,
            order_id,
            OrderStatus::Accepted,
            Actor::System,
            None,
        )
        .await?;
        return Ok((order_id, Some(accepted.order)));
    }
    Ok((order_id, Some(order)))
}

async fn failed(
    conn: &mut PgConn,
    order_id: OrderId,
    amount: Money,
    event_id: &str,
) -> AppResult<Applied> {
    let order = orders::lock(conn, order_id)
        .await?
        .ok_or(ApiError::OrderNotFound)?;
    if order.payment_status != PaymentStatus::Unpaid {
        return Ok((order_id, None));
    }
    let order = orders::set_payment_status(conn, order_id, PaymentStatus::Failed).await?;
    let payment = Payment {
        order_id,
        status: "FAILED",
        amount_cents: amount,
        provider_event_id: event_id,
    };
    payments::upsert(conn, &payment).await?;
    let data = json!({ "event_id": event_id });
    orders::insert_event(conn, order_id, EventKind::PaymentFailed, SYSTEM, data).await?;
    Ok((order_id, Some(order)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"whsec_unit_test";
    const BODY: &[u8] = br#"{"id":"evt_1"}"#;
    const T: i64 = 1_700_000_000;
    // printf '1700000000.{"id":"evt_1"}' | openssl dgst -sha256 -hmac whsec_unit_test
    const SIGNATURE: &str = "2dcfd431e9ec87562e61f7949f4b1f30ec263c81f954d82c770ad82419e05cea";

    fn check(header: &str) -> Result<(), ApiError> {
        verify_signature(SECRET, Some(header), BODY)
    }

    #[test]
    fn a_signature_made_by_openssl_verifies() {
        // Signed in 2023: the age of an event is no reason to refuse it.
        assert_eq!(check(&format!("t={T},v1={SIGNATURE}")), Ok(()));
        let upper = SIGNATURE.to_uppercase();
        assert_eq!(check(&format!("t={T}, v1={upper}")), Ok(()));
        let rotated = format!("t={T},v1={},v1={SIGNATURE}", "00".repeat(32));
        assert_eq!(check(&rotated), Ok(()));
    }

    #[test]
    fn the_timestamp_is_part_of_what_is_signed() {
        assert_eq!(
            check(&format!("t={},v1={SIGNATURE}", T + 1)),
            Err(ApiError::WebhookSignatureInvalid)
        );
    }

    #[test]
    fn malformed_headers_are_told_apart_from_bad_signatures() {
        for header in [
            "",
            "t=1700000000",
            "v1=00",
            "t=abc,v1=00",
            "t=-5,v1=00",
            "t=,v1=00",
            "t=1700000000,t=1700000000,v1=00",
            "t=1700000000,v1=zz",
            "garbage",
        ] {
            assert_eq!(
                check(header),
                Err(ApiError::WebhookSignatureHeaderInvalid),
                "{header}"
            );
        }
        assert_eq!(
            verify_signature(SECRET, None, BODY),
            Err(ApiError::WebhookSignatureHeaderInvalid)
        );
        assert_eq!(
            check(&format!("t={T},v1=00")),
            Err(ApiError::WebhookSignatureInvalid)
        );
    }
}
