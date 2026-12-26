//! Fans one Redis subscription out to every SSE stream in the process.

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use fred::prelude::{ClientLike, EventInterface, PubsubInterface};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio_util::sync::CancellationToken;

use super::{RedisHandle, RedisResultExt};
use crate::errors::AppResult;

const CHANNEL_CAPACITY: usize = 64;
const FORWARD_CAPACITY: usize = 8_192;

/// Raw JSON payloads. A lagging receiver sees `RecvError::Lagged` and must re-read state.
pub type Subscription = broadcast::Receiver<Arc<str>>;

type Channels = HashMap<String, broadcast::Sender<Arc<str>>>;

#[derive(Clone, Default)]
pub struct Hub {
    channels: Arc<Mutex<Channels>>,
}

impl Hub {
    fn channels(&self) -> MutexGuard<'_, Channels> {
        // No code panics while holding the lock, and the map is valid at every step.
        self.channels.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn subscribe(&self, channel: String) -> Subscription {
        self.channels()
            .entry(channel)
            .or_insert_with(|| broadcast::channel(CHANNEL_CAPACITY).0)
            .subscribe()
    }

    fn forward(&self, channel: String, payload: &str) {
        if let Entry::Occupied(entry) = self.channels().entry(channel)
            && entry.get().send(payload.into()).is_err()
        {
            // The last receiver is gone.
            entry.remove();
        }
    }

    /// Messages were lost: make every stream re-read its state, and drop unused channels.
    fn resync_all(&self) {
        let payload: Arc<str> = r#"{"type":"resync"}"#.into();
        self.channels()
            .retain(|_, sender| sender.send(Arc::clone(&payload)).is_ok());
    }

    /// Opens the process-wide subscription and forwards until cancelled.
    ///
    /// Returns once subscribed, with the forwarder to spawn.
    pub async fn connect(
        &self,
        redis: &RedisHandle,
        cancel: CancellationToken,
    ) -> AppResult<impl Future<Output = ()> + Send + use<>> {
        let mut builder = (*redis.builder).clone();
        builder.with_performance_config(|c| c.broadcast_channel_capacity = FORWARD_CAPACITY);
        let client = builder.build_subscriber_client().redis()?;
        let mut messages = client.message_rx();
        let mut reconnects = client.reconnect_rx();
        client.init().await.redis()?;
        let resubscriber = client.manage_subscriptions();
        client
            .psubscribe(vec![redis.key("order:*"), redis.key("rider:*")])
            .await
            .redis()?;

        let hub = self.clone();
        Ok(async move {
            // Channels whose readers left without another message arriving are pruned here.
            let mut prune = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    _ = prune.tick() => hub.channels().retain(|_, s| s.receiver_count() > 0),
                    reconnected = reconnects.recv() => {
                        if reconnected.is_ok() {
                            hub.resync_all();
                        }
                    }
                    message = messages.recv() => match message {
                        Ok(message) => {
                            if let Some(payload) = message.value.as_str() {
                                hub.forward(message.channel.to_string(), &payload);
                            }
                        }
                        Err(RecvError::Lagged(missed)) => {
                            tracing::warn!(missed, "hub fell behind redis, resyncing streams");
                            hub.resync_all();
                        }
                        Err(RecvError::Closed) => break,
                    },
                }
            }
            resubscriber.abort();
            if let Err(error) = client.quit().await {
                tracing::debug!(%error, "subscriber client did not close cleanly");
            }
        })
    }
}
