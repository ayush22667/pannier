mod consumer;
mod presence;
mod relay;

use tokio::task::JoinSet;

use crate::{errors::AppResult, settings::ProcessRole, state::AppState};

/// Starts the background tasks the role needs. They stop when `state.cancel` fires.
pub async fn spawn(state: &AppState, role: ProcessRole) -> AppResult<JoinSet<()>> {
    let mut tasks = JoinSet::new();
    if role.serves_api() {
        let forwarder = state
            .hub
            .connect(&state.redis, state.cancel.clone())
            .await?;
        tasks.spawn(forwarder);
    }
    if role.runs_workers() {
        // The stream (and its group) must exist before the relay writes to it.
        let stream = state.redis.dispatch_stream().await?;
        tasks.spawn(consumer::run(state.clone(), stream));
        tasks.spawn(relay::run(state.clone()));
        tasks.spawn(presence::run(state.clone()));
    }
    Ok(tasks)
}
