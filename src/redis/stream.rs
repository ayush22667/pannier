//! The dispatch queue: a Redis Stream read by one consumer group.

use std::collections::HashMap;

use fred::{
    interfaces::StreamsInterface,
    prelude::{Client, ClientLike, Value},
    types::streams::XReadValue,
};

use super::{RedisHandle, RedisResultExt};
use crate::{errors::AppResult, types::OrderId};

const GROUP: &str = "dispatchers";
const FIELD: &str = "order_id";
/// Bound on a stream nobody consumes. Trimmed entries are re-sent when their lease lapses.
const MAX_LEN: i64 = 100_000;

pub struct StreamEntry {
    pub id: String,
    /// `None` when the entry is malformed; it is still acknowledged.
    pub order_id: Option<OrderId>,
}

impl From<XReadValue<String, String, String>> for StreamEntry {
    fn from((id, fields): XReadValue<String, String, String>) -> Self {
        let order_id = fields.get(FIELD).and_then(|v| v.parse().ok());
        Self { id, order_id }
    }
}

impl RedisHandle {
    /// Appends one entry per order, in one round trip.
    pub async fn enqueue_dispatch(&self, orders: &[OrderId]) -> AppResult<()> {
        let pipeline = self.pool.next().pipeline();
        for id in orders {
            let _: () = pipeline
                .xadd(
                    self.dispatch_key(),
                    false,
                    ("MAXLEN", "~", MAX_LEN),
                    "*",
                    (FIELD, id.to_string()),
                )
                .await
                .redis()?;
        }
        pipeline.all::<Value>().await.redis()?;
        Ok(())
    }

    pub async fn dispatch_stream(&self) -> AppResult<DispatchStream> {
        let stream = DispatchStream {
            client: self.dedicated_client().await?,
            redis: self.clone(),
            key: self.dispatch_key(),
            consumer: format!("c-{}", uuid::Uuid::now_v7().simple()),
        };
        stream.ensure_group().await?;
        Ok(stream)
    }
}

/// One consumer of the dispatch stream, on its own connection.
pub struct DispatchStream {
    client: Client,
    redis: RedisHandle,
    key: String,
    consumer: String,
}

impl DispatchStream {
    /// Creates the group if it is missing, including after Redis lost its data.
    pub async fn ensure_group(&self) -> AppResult<()> {
        let created: Result<(), _> = self
            .redis
            .pool
            .xgroup_create(self.key.as_str(), GROUP, "0", true)
            .await;
        match created {
            Err(error) if error.details().starts_with("BUSYGROUP") => Ok(()),
            other => other.redis(),
        }
    }

    /// Waits up to `block_ms` for new entries.
    pub async fn read(&self, count: u64, block_ms: u64) -> AppResult<Vec<StreamEntry>> {
        let reply: Value = self
            .client
            .xreadgroup(
                GROUP,
                self.consumer.as_str(),
                Some(count),
                Some(block_ms),
                false,
                self.key.as_str(),
                ">",
            )
            .await
            .redis()?;
        if reply.is_null() {
            return Ok(Vec::new());
        }
        let streams: HashMap<String, Vec<XReadValue<String, String, String>>> =
            reply.into_xread_response().redis()?;
        Ok(streams.into_values().flatten().map(Into::into).collect())
    }

    /// Takes over entries whose consumer died before acknowledging them.
    pub async fn reclaim(&self, min_idle_ms: u64) -> AppResult<Vec<StreamEntry>> {
        let (_, entries): (String, Vec<XReadValue<String, String, String>>) = self
            .redis
            .pool
            .xautoclaim_values(
                self.key.as_str(),
                GROUP,
                self.consumer.as_str(),
                min_idle_ms,
                "0-0",
                Some(100),
                false,
            )
            .await
            .redis()?;
        Ok(entries.into_iter().map(Into::into).collect())
    }

    /// Acknowledges and deletes a processed entry.
    pub async fn finish(&self, entry_id: &str) -> AppResult<()> {
        let pipeline = self.redis.pool.next().pipeline();
        let _: () = pipeline
            .xack(self.key.as_str(), GROUP, entry_id)
            .await
            .redis()?;
        let _: () = pipeline.xdel(self.key.as_str(), entry_id).await.redis()?;
        pipeline.all::<Value>().await.redis()?;
        Ok(())
    }

    /// Leaves the group. Call only once every entry read here is finished.
    pub async fn close(&self) {
        let left: Result<(), _> = self
            .redis
            .pool
            .xgroup_delconsumer(self.key.as_str(), GROUP, self.consumer.as_str())
            .await;
        if let Err(error) = left {
            tracing::debug!(%error, "could not remove stream consumer");
        }
        if let Err(error) = self.client.quit().await {
            tracing::debug!(%error, "stream client did not close cleanly");
        }
    }
}
