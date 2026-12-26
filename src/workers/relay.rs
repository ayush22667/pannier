//! Moves due orders from Postgres to the dispatch stream.

use std::time::Duration;

use tokio::time::MissedTickBehavior;

use crate::{db::orders, errors::AppResult, state::AppState};

pub async fn run(state: AppState) {
    let every = Duration::from_millis(state.settings.dispatch.relay_poll_ms);
    let mut ticks = tokio::time::interval(every);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            // Shutdown wins over work that is also due.
            biased;
            () = state.cancel.cancelled() => return,
            _ = ticks.tick() => {}
        }
        if let Err(error) = relay_due(&state).await {
            // Leased orders that did not reach the stream become due again on their own.
            tracing::error!(?error, "dispatch relay failed");
        }
    }
}

async fn relay_due(state: &AppState) -> AppResult<()> {
    let settings = &state.settings.dispatch;
    loop {
        let due = orders::lease_due(
            &mut *state.db.conn().await?,
            settings.lease_secs,
            settings.relay_batch,
        )
        .await?;
        if due.is_empty() {
            return Ok(());
        }
        state.redis.enqueue_dispatch(&due).await?;
        if due.len() < usize::try_from(settings.relay_batch).unwrap_or(usize::MAX) {
            return Ok(());
        }
    }
}
