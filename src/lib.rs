//! Pannier: order dispatch and live tracking.
//!
//! `routes` parse and authorize, `core` holds the rules, `db` and `redis` hold the queries.
//! Postgres owns every invariant; Redis holds state that can be rebuilt.

pub mod auth;
pub mod core;
pub mod db;
pub mod errors;
pub mod redis;
pub mod routes;
pub mod settings;
pub mod simulator;
pub mod state;
pub mod telemetry;
pub mod types;
pub mod workers;

use std::{net::SocketAddr, time::Duration};

use error_stack::ResultExt;
use secrecy::ExposeSecret;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::{
    auth::password,
    db::Db,
    errors::{ApiError, AppResult},
    settings::{Settings, is_blank},
    state::AppState,
};

/// Connects, migrates, serves until SIGTERM or SIGINT, then drains.
pub async fn run(settings: Settings) -> AppResult<()> {
    let db = Db::connect(&settings.database).await?;
    db.migrate().await?;
    seed_admin(&settings, &db).await?;

    let address = (settings.server.host.as_str(), settings.server.port);
    let listener = TcpListener::bind(address)
        .await
        .change_context(ApiError::Internal)
        .attach_with(|| format!("could not listen on {}:{}", address.0, address.1))?;
    let state = AppState::new(settings, db).await?;
    tokio::spawn(cancel_on_signal(state.cancel.clone()));
    serve(state, listener).await
}

async fn seed_admin(settings: &Settings, db: &Db) -> AppResult<()> {
    let auth = &settings.auth;
    if auth.admin_email.is_empty() || is_blank(&auth.admin_password) {
        return Ok(());
    }
    let hash = password::hash(auth.admin_password.expose_secret().to_owned()).await?;
    let email = auth.admin_email.trim().to_lowercase();
    db::accounts::upsert_admin(&mut *db.conn().await?, &email, &hash).await
}

/// Runs the configured role on an open listener until `state.cancel` fires.
pub async fn serve(state: AppState, listener: TcpListener) -> AppResult<()> {
    let role = state.settings.server.role;
    if let Ok(address) = listener.local_addr() {
        state.simulations.listening_on(address.port());
    }
    let mut workers = workers::spawn(&state, role).await?;
    let router = routes::build(&state, role)?;
    tracing::info!(address = ?listener.local_addr().ok(), ?role, "listening");

    let served = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(state.cancel.clone().cancelled_owned());
    let grace = Duration::from_secs(state.settings.server.shutdown_timeout_secs);
    let deadline = {
        let cancel = state.cancel.clone();
        async move {
            cancel.cancelled().await;
            tokio::time::sleep(grace).await;
        }
    };
    tokio::pin!(deadline);

    let outcome = tokio::select! {
        served = served.into_future() => served.change_context(ApiError::Internal),
        () = &mut deadline => {
            tracing::warn!("open connections outlived the shutdown timeout");
            Ok(())
        }
    };
    // Reached without cancellation only if the server failed; stop the workers as well.
    state.cancel.cancel();
    let drained = async { while workers.join_next().await.is_some() {} };
    if tokio::time::timeout(grace, drained).await.is_err() {
        tracing::warn!("workers outlived the shutdown timeout");
    }
    state.redis.close().await;
    outcome
}

async fn cancel_on_signal(cancel: CancellationToken) {
    use tokio::signal::unix::{SignalKind, signal};

    let terminate = async {
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        () = terminate => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    tracing::info!("shutting down");
    cancel.cancel();
}
