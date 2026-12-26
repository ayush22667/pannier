use std::{collections::HashMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use error_stack::Report;
use fred::{
    interfaces::{GeoInterface, PubsubInterface, SortedSetsInterface},
    prelude::{Error as RedisError, Pool, Value},
    types::{
        SortOrder,
        geo::{GeoPosition, GeoUnit, GeoValue},
    },
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use super::{RedisHandle, RedisResultExt, keys};
use crate::{
    errors::{ApiError, AppResult},
    types::{LatLng, RiderId},
};

/// The answer to a radius search.
#[derive(Debug)]
pub struct Nearby {
    /// Online riders and their distance in metres, nearest first.
    pub riders: Vec<(RiderId, f64)>,
    /// The search stopped at its count limit; there may be more riders farther out.
    pub truncated: bool,
}

/// A rider's last reported position.
#[derive(Debug, Clone, Copy)]
pub struct Presence {
    pub position: LatLng,
    pub seen_at: DateTime<Utc>,
}

impl Presence {
    pub fn is_online(&self, offline_after: Duration, now: DateTime<Utc>) -> bool {
        let age = now.signed_duration_since(self.seen_at);
        age.to_std().map_or(true, |age| age <= offline_after)
    }
}

fn geo_value(id: RiderId, at: LatLng) -> GeoValue {
    GeoValue {
        coordinates: GeoPosition {
            longitude: at.lng,
            latitude: at.lat,
        },
        member: id.to_string().into(),
    }
}

#[allow(clippy::cast_precision_loss)] // unix milliseconds stay below 2^53
fn score(at: DateTime<Utc>) -> f64 {
    at.timestamp_millis() as f64
}

/// One position report waiting to be written.
pub(super) struct Ping {
    id: RiderId,
    at: LatLng,
    now: DateTime<Utc>,
    /// Told how the write went.
    written: oneshot::Sender<AppResult<()>>,
}

fn writer_stopped() -> Report<ApiError> {
    Report::new(ApiError::ServiceUnavailable).attach("the ping writer has stopped")
}

/// Writes rider pings to Redis in batches: a group commit.
///
/// One task takes whatever has queued up while the previous batch was on the wire and sends
/// it as a single pipeline: one `GEOADD` and one `ZADD` for all riders, plus their events.
/// Nothing waits for a timer, so a lone ping is written at once, and under load the batches
/// grow by themselves while Redis round trips stay at one per batch instead of one per ping.
pub(super) struct PingWriter {
    pool: Pool,
    prefix: Arc<str>,
}

impl PingWriter {
    /// Pings waiting beyond this make their senders wait: backpressure instead of memory.
    const QUEUE: usize = 4_096;
    /// Most pings written in one pipeline.
    const BATCH: usize = 512;

    /// Starts the writer. It stops once every sender is dropped.
    pub(super) fn start(pool: Pool, prefix: Arc<str>) -> mpsc::Sender<Ping> {
        let (sender, mut queue) = mpsc::channel(Self::QUEUE);
        let writer = Self { pool, prefix };
        tokio::spawn(async move {
            let mut batch = Vec::with_capacity(Self::BATCH);
            while queue.recv_many(&mut batch, Self::BATCH).await > 0 {
                let outcome = writer.write(&batch).await;
                if let Err(error) = &outcome {
                    tracing::warn!(?error, pings = batch.len(), "cannot write rider pings");
                }
                for ping in batch.drain(..) {
                    let outcome = match &outcome {
                        Ok(()) => Ok(()),
                        Err(error) => Err(Report::new(error.current_context().clone())
                            .attach("the batch holding this ping was not written")),
                    };
                    // The request may have been dropped; the write happened regardless.
                    let _ = ping.written.send(outcome);
                }
            }
        });
        sender
    }

    async fn write(&self, batch: &[Ping]) -> AppResult<()> {
        // A rider may be in the batch twice; the later ping is the one to keep.
        let mut latest: HashMap<RiderId, &Ping> = HashMap::with_capacity(batch.len());
        for ping in batch {
            latest.insert(ping.id, ping);
        }
        let positions: Vec<GeoValue> = latest
            .values()
            .map(|ping| geo_value(ping.id, ping.at))
            .collect();
        let seen: Vec<(f64, String)> = latest
            .values()
            .map(|ping| (score(ping.now), ping.id.to_string()))
            .collect();

        let pipeline = self.pool.next().pipeline();
        let _: () = pipeline
            .geoadd(keys::positions_key(&self.prefix), None, false, positions)
            .await
            .redis()?;
        let _: () = pipeline
            .zadd(
                keys::last_seen_key(&self.prefix),
                None,
                None,
                false,
                false,
                seen,
            )
            .await
            .redis()?;
        // Every ping is announced, in the order it arrived.
        for ping in batch {
            let event = json!({
                "type": "location", "lat": ping.at.lat, "lng": ping.at.lng, "ts": ping.now,
            });
            let _: () = pipeline
                .publish(
                    keys::rider_channel(&self.prefix, ping.id),
                    event.to_string(),
                )
                .await
                .redis()?;
        }
        pipeline.all::<Value>().await.redis()?;
        Ok(())
    }
}

impl RedisHandle {
    /// Stores a ping and tells whoever follows the rider.
    ///
    /// The ping joins a queue that [`PingWriter`] empties in batches. This returns once the
    /// batch holding it is written, so a caller that gets `Ok` can rely on the position being
    /// there for the next search.
    pub async fn record_ping(&self, id: RiderId, at: LatLng, now: DateTime<Utc>) -> AppResult<()> {
        let (written, outcome) = oneshot::channel();
        let ping = Ping {
            id,
            at,
            now,
            written,
        };
        // Either side closing means the writer is gone, which only happens at shutdown.
        if self.pings.send(ping).await.is_err() {
            return Err(writer_stopped());
        }
        outcome.await.unwrap_or_else(|_| Err(writer_stopped()))
    }

    /// Puts many riders online at once.
    pub async fn record_positions(
        &self,
        riders: &[(RiderId, LatLng)],
        now: DateTime<Utc>,
    ) -> AppResult<()> {
        if riders.is_empty() {
            return Ok(());
        }
        let positions: Vec<GeoValue> = riders.iter().map(|&(id, at)| geo_value(id, at)).collect();
        let seen: Vec<(f64, String)> = riders
            .iter()
            .map(|(id, _)| (score(now), id.to_string()))
            .collect();
        let pipeline = self.pool.next().pipeline();
        let _: () = pipeline
            .geoadd(self.positions_key(), None, false, positions)
            .await
            .redis()?;
        let _: () = pipeline
            .zadd(self.last_seen_key(), None, None, false, false, seen)
            .await
            .redis()?;
        pipeline.all::<Value>().await.redis()?;
        Ok(())
    }

    /// Online riders around a point, nearest first.
    ///
    /// Staleness is checked here, so the answer never depends on when the sweeper last ran.
    pub async fn nearby_online(
        &self,
        center: LatLng,
        radius_m: f64,
        count: u32,
        now: DateTime<Utc>,
        offline_after: Duration,
    ) -> AppResult<Nearby> {
        let found = self
            .pool
            .geosearch::<Value, _>(
                self.positions_key(),
                None,
                Some(GeoPosition {
                    longitude: center.lng,
                    latitude: center.lat,
                }),
                Some((radius_m, GeoUnit::Meters)),
                None,
                Some(SortOrder::Asc),
                Some((u64::from(count), false)),
                false,
                true,
                false,
            )
            .await
            .and_then(|value| value.into_geo_radius_result(false, true, false))
            .redis()?;

        let truncated = found.len() >= usize::try_from(count).unwrap_or(usize::MAX);
        let nearby: Vec<(RiderId, f64)> = found
            .into_iter()
            .filter_map(|hit| {
                let id = hit.member.as_str()?.parse().ok()?;
                Some((id, hit.distance?))
            })
            .collect();
        if nearby.is_empty() {
            return Ok(Nearby {
                riders: nearby,
                truncated,
            });
        }

        let ids: Vec<RiderId> = nearby.iter().map(|(id, _)| *id).collect();
        let seen = self.last_seen_ms(&ids).await?;
        let cutoff = score(now) - offline_after.as_secs_f64() * 1000.0;
        let riders = nearby
            .into_iter()
            .zip(seen)
            .filter(|(_, seen)| seen.is_some_and(|at| at >= cutoff))
            .map(|(hit, _)| hit)
            .collect();
        Ok(Nearby { riders, truncated })
    }

    /// When each rider last pinged, in unix milliseconds. `None` for riders Redis does not know.
    pub async fn last_seen_ms(&self, riders: &[RiderId]) -> AppResult<Vec<Option<f64>>> {
        if riders.is_empty() {
            return Ok(Vec::new());
        }
        let members: Vec<String> = riders.iter().map(ToString::to_string).collect();
        self.pool
            .zmscore(self.last_seen_key(), members)
            .await
            .redis()
    }

    /// The rider's last position, or `None` once the sweeper has dropped them.
    pub async fn presence(&self, id: RiderId) -> AppResult<Option<Presence>> {
        let member = id.to_string();
        let pipeline = self.pool.next().pipeline();
        let _: () = pipeline
            .geopos(self.positions_key(), member.as_str())
            .await
            .redis()?;
        let _: () = pipeline
            .zscore(self.last_seen_key(), member.as_str())
            .await
            .redis()?;
        let (position, seen): (Value, Option<f64>) = pipeline.all().await.redis()?;

        let Some(position) = parse_position(&position).redis()? else {
            return Ok(None);
        };
        #[allow(clippy::cast_possible_truncation)] // written by `score`
        let seen_at = seen.and_then(|ms| DateTime::from_timestamp_millis(ms as i64));
        Ok(seen_at.map(|seen_at| Presence { position, seen_at }))
    }
}

/// `GEOPOS key member` answers `[[lng, lat]]`, or `[nil]` for an unknown member.
fn parse_position(value: &Value) -> Result<Option<LatLng>, RedisError> {
    let mut value = value;
    // The client collapses single-element arrays in some protocol versions.
    while let Value::Array(items) = value {
        match items.as_slice() {
            [lng, lat] => {
                return Ok(lng
                    .as_f64()
                    .zip(lat.as_f64())
                    .map(|(lng, lat)| LatLng::new(lat, lng)));
            }
            [only] => value = only,
            _ => break,
        }
    }
    if value.is_null() || matches!(value, Value::Array(items) if items.is_empty()) {
        Ok(None)
    } else {
        Err(RedisError::new(
            fred::error::ErrorKind::Parse,
            "unexpected GEOPOS reply",
        ))
    }
}
