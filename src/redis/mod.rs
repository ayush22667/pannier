//! Redis holds rebuildable state only: presence, the dispatch stream, pub/sub, buckets, caches.
//! Nothing outside this module touches a Redis client.

mod geo;
mod hub;
mod keys;
mod scripts;
mod stream;

use std::{sync::Arc, time::Duration};

use error_stack::{Report, ResultExt};
use fred::prelude::{
    Builder, Client, ClientLike, Config, Error as RedisError, ErrorKind, Expiration, KeysInterface,
    Pool, PubsubInterface, ReconnectPolicy,
};
use secrecy::ExposeSecret;
use serde::Serialize;
use tokio::sync::mpsc;

pub use geo::{Nearby, Presence};
pub use hub::{Hub, Subscription};
pub use scripts::BucketDecision;
pub use stream::{DispatchStream, StreamEntry};

use crate::{
    errors::{ApiError, AppResult},
    settings,
    types::{LatLng, OrderId, RiderId},
};

#[derive(Clone)]
pub struct RedisHandle {
    pool: Pool,
    builder: Arc<Builder>,
    prefix: Arc<str>,
    /// The queue of rider pings waiting for [`geo::PingWriter`].
    pings: mpsc::Sender<geo::Ping>,
}

impl RedisHandle {
    pub async fn connect(settings: &settings::Redis) -> AppResult<Self> {
        let config = Config::from_url(settings.url.expose_secret()).redis()?;
        let mut builder = Builder::from_config(config);
        builder
            .set_policy(ReconnectPolicy::new_exponential(0, 100, 5_000, 2))
            .with_connection_config(|c| c.connection_timeout = Duration::from_secs(5));

        // Request-path commands must fail rather than hang when Redis stalls. Blocking
        // readers get their own clients, built without this timeout.
        let mut pooled = builder.clone();
        pooled.with_performance_config(|c| c.default_command_timeout = Duration::from_secs(3));
        let pool = pooled.build_pool(settings.pool_size).redis()?;
        pool.init().await.redis()?;

        let prefix: Arc<str> = settings.key_prefix.as_str().into();
        Ok(Self {
            pings: geo::PingWriter::start(pool.clone(), Arc::clone(&prefix)),
            pool,
            builder: Arc::new(builder),
            prefix,
        })
    }

    /// A connection of its own, for commands that block.
    async fn dedicated_client(&self) -> AppResult<Client> {
        let client = self.builder.build().redis()?;
        client.init().await.redis()?;
        Ok(client)
    }

    pub async fn ping(&self) -> AppResult<()> {
        self.pool.ping::<()>(None).await.redis()
    }

    pub async fn close(&self) {
        if let Err(error) = self.pool.quit().await {
            tracing::debug!(%error, "redis pool did not close cleanly");
        }
    }

    /// Publishes to everyone following the order.
    ///
    /// Best effort: the state change is already committed and SSE clients recover through a
    /// fresh snapshot, so a failure is logged and swallowed.
    pub async fn publish_order(&self, id: OrderId, event: &impl Serialize) {
        self.publish(self.order_channel(id), event).await;
    }

    pub async fn publish_rider(&self, id: RiderId, event: &impl Serialize) {
        self.publish(self.rider_channel(id), event).await;
    }

    async fn publish(&self, channel: String, event: &impl Serialize) {
        let payload = match serde_json::to_string(event) {
            Ok(payload) => payload,
            Err(error) => {
                tracing::error!(%error, channel, "event is not serializable");
                return;
            }
        };
        if let Err(error) = self
            .pool
            .next()
            .publish::<(), _, _>(channel.as_str(), payload)
            .await
        {
            tracing::warn!(%error, channel, "publish failed");
        }
    }

    pub async fn cached_surge(&self, cell: &str) -> AppResult<Option<f64>> {
        self.pool.get(self.surge_key(cell)).await.redis()
    }

    pub async fn cache_surge(&self, cell: &str, multiplier: f64, ttl_secs: u32) -> AppResult<()> {
        let expire = Expiration::EX(i64::from(ttl_secs.max(1)));
        self.pool
            .set(self.surge_key(cell), multiplier, Some(expire), None, false)
            .await
            .redis()
    }

    /// Notes that the rider may hold an open offer for the next `ttl_secs`.
    ///
    /// A hint for polling, never the truth: what the rider may accept is decided in Postgres.
    pub async fn mark_offer(&self, rider: RiderId, ttl_secs: i64) -> AppResult<()> {
        let expire = Expiration::EX(ttl_secs.max(1));
        self.pool
            .set(self.offer_marker_key(rider), 1, Some(expire), None, false)
            .await
            .redis()
    }

    /// `false` when no offer was marked for the rider lately, so there is nothing to look up.
    pub async fn may_hold_offer(&self, rider: RiderId) -> AppResult<bool> {
        let found: i64 = self
            .pool
            .exists(self.offer_marker_key(rider))
            .await
            .redis()?;
        Ok(found > 0)
    }

    /// Driving seconds per leg of a path that was routed before.
    pub async fn cached_route(&self, path: &str) -> AppResult<Option<Vec<f64>>> {
        let legs: Option<String> = self.pool.get(self.route_key(path)).await.redis()?;
        // An entry nobody can read is as good as none.
        Ok(legs.and_then(|legs| serde_json::from_str(&legs).ok()))
    }

    pub async fn cache_route(&self, path: &str, legs: &[f64], ttl_secs: u32) -> AppResult<()> {
        let legs = serde_json::to_string(legs).change_context(ApiError::Internal)?;
        let expire = Expiration::EX(i64::from(ttl_secs.max(1)));
        self.pool
            .set(self.route_key(path), legs, Some(expire), None, false)
            .await
            .redis()
    }

    /// The road a path follows, if it was traced before.
    pub async fn cached_shape(&self, path: &str) -> AppResult<Option<Vec<LatLng>>> {
        let line: Option<String> = self.pool.get(self.shape_key(path)).await.redis()?;
        Ok(line.and_then(|line| serde_json::from_str(&line).ok()))
    }

    pub async fn cache_shape(&self, path: &str, line: &[LatLng], ttl_secs: u32) -> AppResult<()> {
        let line = serde_json::to_string(line).change_context(ApiError::Internal)?;
        let expire = Expiration::EX(i64::from(ttl_secs.max(1)));
        self.pool
            .set(self.shape_key(path), line, Some(expire), None, false)
            .await
            .redis()
    }
}

/// Maps Redis errors to the public error at the `redis` boundary.
trait RedisResultExt<T> {
    fn redis(self) -> AppResult<T>;
}

impl<T> RedisResultExt<T> for Result<T, RedisError> {
    fn redis(self) -> AppResult<T> {
        self.map_err(|error| {
            let public = match error.kind() {
                ErrorKind::IO
                | ErrorKind::Timeout
                | ErrorKind::Canceled
                | ErrorKind::Backpressure => ApiError::ServiceUnavailable,
                _ => ApiError::Internal,
            };
            Report::new(error).change_context(public)
        })
        .attach("redis command failed")
    }
}
