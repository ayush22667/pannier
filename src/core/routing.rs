//! How long it takes to drive somewhere: along real roads when a Mapbox access token is
//! configured and Mapbox answers, else estimated from the straight line.

use std::{
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use error_stack::ResultExt;
use reqwest::StatusCode;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::eta::travel_secs;
use crate::{
    errors::{ApiError, AppResult},
    settings,
    state::AppState,
    types::LatLng,
};

/// How far a point may be from the nearest road. Without a limit, a point in the sea would be
/// moved to some far-away road and get a confident, wrong time.
const MAX_METRES_TO_ROAD: u32 = 1_000;
/// The most points the Directions API takes in one request.
const MAX_POINTS: usize = 25;

/// What an arrival time is based on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EtaSource {
    /// Driving times along real roads.
    Road,
    /// Distance as the crow flies and an average speed.
    StraightLine,
}

/// Driving time between each pair of neighbouring points.
#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    pub legs: Vec<f64>,
    pub source: EtaSource,
}

impl Drive {
    pub fn seconds(&self) -> f64 {
        self.legs.iter().sum()
    }

    pub fn straight_line(eta: &settings::Eta, points: &[LatLng]) -> Self {
        Self {
            legs: points
                .iter()
                .zip(points.iter().skip(1))
                .map(|(from, to)| travel_secs(eta, *from, *to))
                .collect(),
            source: EtaSource::StraightLine,
        }
    }
}

/// Times a drive through `points`, in that order. Always answers.
pub async fn drive(state: &AppState, points: &[LatLng]) -> Drive {
    if (2..=MAX_POINTS).contains(&points.len())
        && let Some(engine) = &state.road_engine
        && let Some(legs) = road_legs(state, engine, points).await
    {
        return Drive {
            legs,
            source: EtaSource::Road,
        };
    }
    Drive::straight_line(&state.settings.eta, points)
}

async fn road_legs(state: &AppState, engine: &RoadEngine, points: &[LatLng]) -> Option<Vec<f64>> {
    let path = path(points);
    match state.redis.cached_route(&path).await {
        Ok(Some(legs)) if legs.len() + 1 == points.len() => return Some(legs),
        Ok(_) => {}
        Err(error) => tracing::warn!(?error, "route cache unavailable"),
    }
    ask(state, engine, &path, points.len())
        .await
        .map(|road| road.legs)
}

/// Asks the engine once for both the times and the shape, and caches both: whoever is told
/// the arrival time usually draws the line next, and requests per minute are limited.
async fn ask(state: &AppState, engine: &RoadEngine, path: &str, points: usize) -> Option<Road> {
    if engine.is_resting() {
        return None;
    }
    let road = match engine.road(path, points).await {
        Ok(road) => road,
        // Says something about these points, not about the engine.
        Err(RoutingError::NoRoute) => return None,
        Err(error) => {
            tracing::warn!(%error, "routing engine failed, doing without it for a while");
            engine.rest();
            return None;
        }
    };
    let ttl = state.settings.routing.cache_ttl_secs;
    let cached = tokio::try_join!(
        state.redis.cache_route(path, &road.legs, ttl),
        state.redis.cache_shape(path, &road.line, ttl),
    );
    if let Err(error) = cached {
        tracing::warn!(?error, "cannot cache a route");
    }
    Some(road)
}

/// The line to draw for a drive, and whether it follows roads.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RoadPath {
    /// `road`: the line follows the streets. `straight_line`: it only joins the stops.
    pub source: EtaSource,
    /// In driving order. Empty when there is nothing left to drive.
    pub points: Vec<LatLng>,
}

/// The line a drive through `points` follows. Always answers: without a routing engine, or
/// when it cannot help, the line joins the points directly.
pub async fn trace(state: &AppState, points: &[LatLng]) -> RoadPath {
    if (2..=MAX_POINTS).contains(&points.len())
        && let Some(engine) = &state.road_engine
        && let Some(line) = road_shape(state, engine, points).await
    {
        return RoadPath {
            source: EtaSource::Road,
            points: line,
        };
    }
    RoadPath {
        source: EtaSource::StraightLine,
        points: points.to_vec(),
    }
}

/// Like [`road_legs`], for the shape.
async fn road_shape(
    state: &AppState,
    engine: &RoadEngine,
    points: &[LatLng],
) -> Option<Vec<LatLng>> {
    let path = path(points);
    match state.redis.cached_shape(&path).await {
        Ok(Some(line)) => return Some(line),
        Ok(None) => {}
        Err(error) => tracing::warn!(?error, "route cache unavailable"),
    }
    ask(state, engine, &path, points.len())
        .await
        .map(|road| road.line)
}

/// The points as the Directions API wants them, longitude first. Four decimals are about
/// 11 metres, so a rider standing still keeps hitting the cache despite GPS noise.
fn path(points: &[LatLng]) -> String {
    let points: Vec<String> = points
        .iter()
        .map(|at| format!("{:.4},{:.4}", at.lng, at.lat))
        .collect();
    points.join(";")
}

#[derive(Debug, thiserror::Error)]
enum RoutingError {
    #[error("request failed: {0}")]
    Transport(#[from] reqwest::Error),
    #[error("engine answered {status} {code}")]
    Refused { status: StatusCode, code: String },
    #[error("engine answered with an unusable route")]
    Malformed,
    #[error("no road connects these points")]
    NoRoute,
}

/// A client for the Mapbox Directions API.
pub struct RoadEngine {
    http: reqwest::Client,
    /// Everything of the request URL before the points.
    directions_url: String,
    token: SecretString,
    retry_after: Duration,
    /// Set after a failure, so that not every request waits for the same timeout.
    resting_until: Mutex<Option<Instant>>,
}

impl RoadEngine {
    /// `None` when no access token is configured.
    pub fn from_settings(settings: &settings::Routing) -> AppResult<Option<Self>> {
        if settings::is_blank(&settings.mapbox_token) {
            return Ok(None);
        }
        Ok(Some(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_millis(settings.timeout_ms))
                .user_agent(concat!("pannier/", env!("CARGO_PKG_VERSION")))
                .build()
                .change_context(ApiError::Internal)?,
            directions_url: format!(
                "{}/directions/v5/{}",
                settings.base_url.trim_end_matches('/'),
                settings.profile.trim_matches('/')
            ),
            token: settings.mapbox_token.clone(),
            retry_after: Duration::from_secs(settings.retry_after_secs),
            resting_until: Mutex::new(None),
        }))
    }

    fn is_resting(&self) -> bool {
        self.resting_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|until| Instant::now() < until)
    }

    fn rest(&self) {
        *self
            .resting_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + self.retry_after);
    }

    /// The road through every point of the path.
    async fn road(&self, path: &str, points: usize) -> Result<Road, RoutingError> {
        let route = self.directions(path, points).await?;
        let legs: Vec<f64> = route.legs.into_iter().map(|leg| leg.duration).collect();
        let line: Vec<LatLng> = route
            .geometry
            .coordinates
            .into_iter()
            .filter(|(lng, lat)| lng.is_finite() && lat.is_finite())
            // GeoJSON puts the longitude first.
            .map(|(lng, lat)| LatLng::new(lat, lng))
            .collect();
        let usable = legs.len() + 1 == points
            && legs.iter().all(|s| s.is_finite() && *s >= 0.0)
            && line.len() >= 2;
        if usable {
            Ok(Road { legs, line })
        } else {
            Err(RoutingError::Malformed)
        }
    }

    /// One Directions request.
    async fn directions(&self, path: &str, points: usize) -> Result<Route, RoutingError> {
        #[derive(Deserialize)]
        struct Answer {
            code: String,
            #[serde(default)]
            routes: Vec<Route>,
        }

        let radiuses = vec![MAX_METRES_TO_ROAD.to_string(); points].join(";");
        let url = format!("{}/{path}", self.directions_url);
        let query = [
            ("overview", "full"),
            ("geometries", "geojson"),
            ("radiuses", radiuses.as_str()),
            ("access_token", self.token.expose_secret()),
        ];
        let url =
            reqwest::Url::parse_with_params(&url, query).map_err(|_| RoutingError::Malformed)?;
        let sent = self.http.get(url).send().await;
        // The URL carries the token, and errors end up in the log.
        let response = sent.map_err(reqwest::Error::without_url)?;
        let status = response.status();
        let body = response
            .bytes()
            .await
            .map_err(reqwest::Error::without_url)?;
        // Refusals are JSON with a code too, unless a proxy in between made them.
        let Ok(answer) = serde_json::from_slice::<Answer>(&body) else {
            return Err(if status.is_success() {
                RoutingError::Malformed
            } else {
                RoutingError::Refused {
                    status,
                    code: String::new(),
                }
            });
        };
        match answer.code.as_str() {
            "Ok" => {}
            "NoRoute" | "NoSegment" => return Err(RoutingError::NoRoute),
            _ => {
                return Err(RoutingError::Refused {
                    status,
                    code: answer.code,
                });
            }
        }
        answer
            .routes
            .into_iter()
            .next()
            .ok_or(RoutingError::Malformed)
    }
}

/// A drive along real roads.
struct Road {
    /// Driving seconds between each pair of neighbouring points.
    legs: Vec<f64>,
    /// The points to draw a line through.
    line: Vec<LatLng>,
}

/// The first route of a Directions answer.
#[derive(Deserialize)]
struct Route {
    #[serde(default)]
    legs: Vec<Leg>,
    geometry: Geometry,
}

#[derive(Deserialize)]
struct Leg {
    duration: f64,
}

/// A GeoJSON line: `[longitude, latitude]` pairs.
#[derive(Deserialize)]
struct Geometry {
    coordinates: Vec<(f64, f64)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_longitude_first_and_ignores_gps_noise() {
        let there = LatLng::new(12.98, 77.6);
        let steady = path(&[LatLng::new(12.971_61, 77.594_62), there]);
        assert_eq!(steady, "77.5946,12.9716;77.6000,12.9800");
        assert_eq!(
            steady,
            path(&[LatLng::new(12.971_63, 77.594_58), there]),
            "two metres are not a move"
        );
    }
}
