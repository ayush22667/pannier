use diesel::prelude::*;
use diesel_async::RunQueryDsl;
use serde_json::Value;

use super::{
    PgConn,
    schema::{payments, webhook_events},
};
use crate::{
    errors::{AppResult, DbResultExt},
    types::{Money, OrderId},
};

/// Claims a provider event id. `false` means it was already processed; a concurrent delivery
/// of the same id waits here until the first one commits or rolls back.
pub async fn claim_event(
    conn: &mut PgConn,
    id: &str,
    kind: &str,
    payload: &Value,
) -> AppResult<bool> {
    let inserted = diesel::insert_into(webhook_events::table)
        .values((
            webhook_events::id.eq(id),
            webhook_events::kind.eq(kind),
            webhook_events::payload.eq(payload),
            webhook_events::outcome.eq("PROCESSED"),
        ))
        .on_conflict(webhook_events::id)
        .do_nothing()
        .execute(conn)
        .await
        .db()?;
    Ok(inserted == 1)
}

pub async fn finish_event(
    conn: &mut PgConn,
    id: &str,
    order_id: Option<OrderId>,
    outcome: &str,
) -> AppResult<()> {
    diesel::update(webhook_events::table.find(id))
        .set((
            webhook_events::order_id.eq(order_id),
            webhook_events::outcome.eq(outcome),
        ))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

#[derive(Insertable, AsChangeset)]
#[diesel(table_name = payments)]
pub struct Payment<'a> {
    pub order_id: OrderId,
    pub status: &'a str,
    pub amount_cents: Money,
    pub provider_event_id: &'a str,
}

/// Records the latest outcome for the order.
pub async fn upsert(conn: &mut PgConn, payment: &Payment<'_>) -> AppResult<()> {
    diesel::insert_into(payments::table)
        .values(payment)
        .on_conflict(payments::order_id)
        .do_update()
        .set(payment)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}
