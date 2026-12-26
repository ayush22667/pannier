//! Test actors for load tests and the simulator.

use chrono::Utc;
use diesel_async::AsyncConnection;

use crate::{
    db::accounts,
    errors::{AppError, AppResult},
    state::AppState,
    types::{AccountId, LatLng, RiderId, Role},
};

const RIDER_SPREAD_M: f64 = 1_000.0;
const CUSTOMER_SPREAD_M: f64 = 1_500.0;

pub struct ActorRequest {
    pub riders: usize,
    pub restaurants: usize,
    pub customers: usize,
    pub near: LatLng,
    pub rider_capacity: i32,
}

pub struct Actor {
    /// Prefixed with the actor's role.
    pub id: String,
    pub token: String,
}

pub struct Actors {
    pub riders: Vec<Actor>,
    pub restaurants: Vec<Actor>,
    pub customers: Vec<Actor>,
}

/// Creates the actors in one transaction and puts the riders online.
pub async fn create_actors(state: &AppState, request: &ActorRequest) -> AppResult<Actors> {
    let riders = scatter(request.near, RIDER_SPREAD_M, request.riders);
    // Exactly at `near`: whoever asked for a point there measures "nearest" from it.
    let restaurants = scatter(request.near, 0.0, request.restaurants);
    let customers = scatter(request.near, CUSTOMER_SPREAD_M, request.customers);

    state
        .db
        .conn()
        .await?
        .transaction(async |conn| {
            for (role, actors) in [
                (Role::Rider, &riders),
                (Role::Restaurant, &restaurants),
                (Role::Customer, &customers),
            ] {
                accounts::insert_actors(conn, role, actors, request.rider_capacity).await?;
            }
            Ok::<_, AppError>(())
        })
        .await
        .map_err(AppError::into_report)?;
    let positions: Vec<(RiderId, LatLng)> =
        riders.iter().map(|&(id, at)| (id.into(), at)).collect();
    state.redis.record_positions(&positions, Utc::now()).await?;

    let with_tokens = |role: Role, actors: &[(AccountId, LatLng)]| {
        actors
            .iter()
            .map(|&(id, _)| {
                let token = state.jwt.issue(id, role)?;
                Ok(Actor {
                    id: id.text(role),
                    token,
                })
            })
            .collect::<AppResult<Vec<_>>>()
    };
    Ok(Actors {
        riders: with_tokens(Role::Rider, &riders)?,
        restaurants: with_tokens(Role::Restaurant, &restaurants)?,
        customers: with_tokens(Role::Customer, &customers)?,
    })
}

/// Uniform over the disc around `near`.
fn scatter(near: LatLng, radius_m: f64, count: usize) -> Vec<(AccountId, LatLng)> {
    (0..count)
        .map(|_| {
            let distance = radius_m * rand::random::<f64>().sqrt();
            let (sin, cos) = (rand::random::<f64>() * std::f64::consts::TAU).sin_cos();
            (
                AccountId::new(),
                near.offset_m(distance * cos, distance * sin),
            )
        })
        .collect()
}
