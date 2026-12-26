//! The simulator, started by an admin and run by the service against itself.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use chrono::{DateTime, Utc};
use error_stack::{Report, ResultExt};
use secrecy::ExposeSecret;

use crate::{
    errors::{ApiError, AppResult},
    simulator::{Args, Outcome, World, simulate},
    state::AppState,
    types::LatLng,
};

/// Mysuru: far outside the dispatch radius of the city the web app and the examples use, so
/// simulated riders are never offered anybody else's orders.
const CITY: LatLng = LatLng::new(12.2958, 76.6394);
/// Followed orders ask the routing service for a new ETA on every move, which is billed.
const STREAMS: usize = 10;

pub struct Run {
    pub world: Arc<World>,
    pub started_at: DateTime<Utc>,
    /// Set once, at the end; `Err` when the simulation could not be played.
    pub outcome: OnceLock<Result<Outcome, String>>,
}

/// The latest simulation of this process.
#[derive(Default)]
pub struct Simulations {
    /// Where this process listens.
    port: OnceLock<u16>,
    latest: Mutex<Option<Arc<Run>>>,
}

impl Simulations {
    pub fn listening_on(&self, port: u16) {
        self.port.get_or_init(|| port);
    }

    pub fn latest(&self) -> Option<Arc<Run>> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Starts a simulation, unless one is still running.
pub fn start(state: &AppState) -> AppResult<Arc<Run>> {
    let port = state
        .simulations
        .port
        .get()
        .ok_or_else(|| Report::new(ApiError::Internal))?;
    let secret = state.settings.payments.webhook_secret.expose_secret();
    let mut args = Args::defaults(&format!("http://127.0.0.1:{port}"), secret)
        .change_context(ApiError::Internal)?;
    args.near = CITY;
    args.streams = STREAMS;
    let world = World::new(args)
        .map_err(|error| Report::new(ApiError::Internal).attach(error.to_string()))?;

    let run = Arc::new(Run {
        world,
        started_at: Utc::now(),
        outcome: OnceLock::new(),
    });
    {
        let mut latest = state
            .simulations
            .latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if latest
            .as_ref()
            .is_some_and(|run| run.outcome.get().is_none())
        {
            return Err(ApiError::SimulationRunning.into());
        }
        *latest = Some(Arc::clone(&run));
    }
    tokio::spawn(play(state.clone(), Arc::clone(&run)));
    Ok(run)
}

async fn play(state: AppState, run: Arc<Run>) {
    // Its own task, so that a panic ends the run instead of leaving it running forever.
    let mut playing = tokio::spawn(simulate(Arc::clone(&run.world)));
    let outcome = tokio::select! {
        () = state.cancel.cancelled() => {
            playing.abort();
            Err("the service was stopped".to_owned())
        }
        played = &mut playing => match played {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(error)) => Err(error.to_string()),
            Err(error) => Err(error.to_string()),
        },
    };
    run.world.stop();
    match &outcome {
        Ok(outcome) => tracing::info!(passed = outcome.passed, "simulation finished"),
        Err(error) => tracing::error!(%error, "simulation could not run"),
    }
    run.outcome.get_or_init(|| outcome);
}
