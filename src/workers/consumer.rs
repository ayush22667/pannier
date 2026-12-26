//! Reads the dispatch stream and runs the handler, a bounded number at a time.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::{sync::Semaphore, task::JoinSet};

use crate::{
    core::dispatch,
    errors::AppResult,
    redis::{DispatchStream, StreamEntry},
    state::AppState,
};

const READ_COUNT: u64 = 16;
const BLOCK_MS: u64 = 2_000;
const RECLAIM_EVERY: Duration = Duration::from_secs(30);
const PAUSE_AFTER_ERROR: Duration = Duration::from_secs(1);

pub async fn run(state: AppState, stream: DispatchStream) {
    let stream = Arc::new(stream);
    let permits = Arc::new(Semaphore::new(state.settings.dispatch.consumer_concurrency));
    let mut running = JoinSet::new();
    let mut reclaimed_at = Instant::now();

    loop {
        let read = tokio::select! {
            // Shutdown wins over work that is also due.
            biased;
            () = state.cancel.cancelled() => break,
            read = next_entries(&state, &stream, &mut reclaimed_at) => read,
        };
        let entries = match read {
            Ok(entries) => entries,
            Err(error) => {
                tracing::error!(?error, "cannot read the dispatch stream");
                tokio::time::sleep(PAUSE_AFTER_ERROR).await;
                // Redis may have restarted empty, taking the group with it.
                if let Err(error) = stream.ensure_group().await {
                    tracing::warn!(?error, "cannot create the dispatch group");
                }
                continue;
            }
        };
        for entry in entries {
            // Never closed, so this only waits for a free slot.
            let Ok(permit) = Arc::clone(&permits).acquire_owned().await else {
                break;
            };
            let (state, stream) = (state.clone(), Arc::clone(&stream));
            running.spawn(async move {
                process(&state, &stream, entry).await;
                drop(permit);
            });
        }
        while running.try_join_next().is_some() {}
    }

    while running.join_next().await.is_some() {}
    stream.close().await;
}

async fn next_entries(
    state: &AppState,
    stream: &DispatchStream,
    reclaimed_at: &mut Instant,
) -> AppResult<Vec<StreamEntry>> {
    if reclaimed_at.elapsed() >= RECLAIM_EVERY {
        *reclaimed_at = Instant::now();
        let abandoned = stream
            .reclaim(state.settings.dispatch.reclaim_idle_ms)
            .await?;
        if !abandoned.is_empty() {
            return Ok(abandoned);
        }
    }
    stream.read(READ_COUNT, BLOCK_MS).await
}

/// Handles one entry and then acknowledges it. A failed order is not lost: its lease in
/// Postgres lapses and the relay sends it again.
async fn process(state: &AppState, stream: &DispatchStream, entry: StreamEntry) {
    match entry.order_id {
        Some(order_id) => {
            if let Err(error) = dispatch::handle(state, order_id).await {
                tracing::error!(?error, %order_id, "dispatch failed");
            }
        }
        None => tracing::warn!(entry = entry.id, "malformed dispatch entry"),
    }
    if let Err(error) = stream.finish(&entry.id).await {
        tracing::warn!(
            ?error,
            entry = entry.id,
            "cannot acknowledge dispatch entry"
        );
    }
}
