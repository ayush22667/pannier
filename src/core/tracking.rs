//! What is known about an order right now: rider position, load and ETA.

use async_stream::stream;
use chrono::{DateTime, Utc};
use futures::Stream;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use utoipa::ToSchema;

use super::{
    eta::{Estimate, Plan},
    routing::{self, EtaSource},
    surge,
};
use crate::{
    db::orders::{self, ActiveOrder, Order},
    errors::AppResult,
    redis::{Presence, Subscription},
    state::AppState,
    types::{LatLng, OrderId, OrderStatus, RiderId},
};

/// The live side of an order, next to the durable row.
#[derive(Debug, Clone)]
pub struct Live {
    pub presence: Option<Presence>,
    /// Everything the assigned rider carries.
    pub rider_orders: Vec<ActiveOrder>,
    pub surge: f64,
}

impl Live {
    const NONE: Self = Self {
        presence: None,
        rider_orders: Vec::new(),
        surge: 1.0,
    };

    pub async fn load(state: &AppState, order: &Order) -> AppResult<Self> {
        if order.status.is_terminal() {
            return Ok(Self::NONE);
        }
        let Some(rider_id) = order.rider_id else {
            return Ok(Self {
                surge: surge::multiplier(state, &order.pickup_cell, order.pickup()).await,
                ..Self::NONE
            });
        };
        let (surge, presence, rider_orders) = tokio::join!(
            surge::multiplier(state, &order.pickup_cell, order.pickup()),
            presence(state, rider_id),
            async {
                let mut conn = state.db.conn().await?;
                orders::active_for_riders(&mut conn, &[rider_id]).await
            },
        );
        Ok(Self {
            presence,
            rider_orders: rider_orders?,
            surge,
        })
    }

    pub async fn estimate(
        &self,
        state: &AppState,
        order: &Order,
        now: DateTime<Utc>,
    ) -> Option<Estimate> {
        let plan = Plan::new(
            &state.settings.eta,
            order,
            self.presence
                .filter(|p| p.is_online(state.settings.location.offline_after(), now))
                .map(|p| p.position),
            &self.rider_orders,
            self.surge,
            now,
        )?;
        let drive = routing::drive(state, &plan.points).await;
        Some(plan.arrival(order, &drive, now))
    }

    /// The line still to be driven before the order arrives: from the rider through every
    /// stop up to this order's door, or from the restaurant to the door while nobody is
    /// assigned. Empty once the order is finished, and while its rider cannot be located.
    pub async fn path_ahead(
        &self,
        state: &AppState,
        order: &Order,
        now: DateTime<Utc>,
    ) -> routing::RoadPath {
        let plan = Plan::new(
            &state.settings.eta,
            order,
            self.presence
                .filter(|p| p.is_online(state.settings.location.offline_after(), now))
                .map(|p| p.position),
            &self.rider_orders,
            self.surge,
            now,
        );
        let stops = plan.map(|plan| plan.points).unwrap_or_default();
        routing::trace(state, &stops).await
    }
}

/// Rider position, or `None` when it is unknown or Redis cannot answer: an order stays
/// readable without it.
pub async fn presence(state: &AppState, rider_id: RiderId) -> Option<Presence> {
    state
        .redis
        .presence(rider_id)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(?error, %rider_id, "rider position unavailable");
            None
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    /// Full current state. Always the first event, and sent again after missed updates.
    Snapshot,
    /// The order's status changed.
    Status,
    /// A rider accepted the order.
    RiderAssigned,
    /// The rider went silent before pickup; the order is looking for another one.
    RiderReleased,
    /// The rider moved.
    Location,
    /// The rider stopped reporting; `location` is the last known one.
    RiderOffline,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
pub struct TrackLocation {
    pub lat: f64,
    pub lng: f64,
    pub updated_at: DateTime<Utc>,
}

/// The `data` of every tracking event. Every event carries the full state, so a client may
/// render the latest one and forget the rest.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TrackEvent {
    #[serde(rename = "type")]
    pub kind: TrackKind,
    pub order_id: OrderId,
    pub status: OrderStatus,
    pub rider_id: Option<RiderId>,
    /// `null` until a rider is assigned and has reported a position.
    pub location: Option<TrackLocation>,
    #[schema(example = 540)]
    pub eta_seconds: Option<i64>,
    pub eta_at: Option<DateTime<Utc>>,
    /// `null` when there is no ETA, or nothing left to drive.
    pub eta_source: Option<EtaSource>,
    pub ts: DateTime<Utc>,
}

/// Published by [`super::orders::announce`], or by the hub after it missed messages.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OrderMessage {
    Status { order: Box<Order> },
    RiderAssigned { order: Box<Order> },
    RiderReleased { order: Box<Order> },
    Resync,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RiderMessage {
    Location {
        lat: f64,
        lng: f64,
        ts: DateTime<Utc>,
    },
    RouteChanged,
    Offline,
    Resync,
}

enum Incoming {
    Order(OrderMessage),
    Rider(RiderMessage),
}

/// One client's view of one order.
struct Tracker {
    state: AppState,
    order_updates: Subscription,
    rider_updates: Option<Subscription>,
    order: Order,
    live: Live,
}

impl Tracker {
    /// Takes over an order's new state. The rider channel is joined before the rider is read,
    /// so no ping falls between the two.
    async fn adopt(&mut self, order: Order) -> AppResult<()> {
        if order.rider_id != self.order.rider_id || self.rider_updates.is_none() {
            self.rider_updates = order
                .rider_id
                .map(|id| self.state.hub.subscribe(self.state.redis.rider_channel(id)));
        }
        self.live = Box::pin(Live::load(&self.state, &order)).await?;
        self.order = order;
        Ok(())
    }

    /// Next message from either channel; `None` once there will be no more.
    async fn next(&mut self) -> Option<Incoming> {
        loop {
            let rider = async {
                match &mut self.rider_updates {
                    Some(updates) => updates.recv().await,
                    None => std::future::pending().await,
                }
            };
            let incoming = tokio::select! {
                () = self.state.cancel.cancelled() => return None,
                message = self.order_updates.recv() => match message {
                    Ok(payload) => serde_json::from_str(&payload).map(Incoming::Order),
                    Err(RecvError::Lagged(_)) => Ok(Incoming::Order(OrderMessage::Resync)),
                    Err(RecvError::Closed) => return None,
                },
                message = rider => match message {
                    Ok(payload) => serde_json::from_str(&payload).map(Incoming::Rider),
                    Err(RecvError::Lagged(_)) => Ok(Incoming::Rider(RiderMessage::Resync)),
                    Err(RecvError::Closed) => return None,
                },
            };
            match incoming {
                Ok(incoming) => return Some(incoming),
                Err(error) => tracing::warn!(%error, "unreadable tracking message"),
            }
        }
    }

    /// Applies a message. Returns the event to send, if the client can see a difference.
    async fn apply(&mut self, incoming: Incoming) -> AppResult<Option<TrackKind>> {
        match incoming {
            Incoming::Order(OrderMessage::Status { order }) => {
                self.advance(*order, TrackKind::Status).await
            }
            Incoming::Order(OrderMessage::RiderAssigned { order }) => {
                self.advance(*order, TrackKind::RiderAssigned).await
            }
            Incoming::Order(OrderMessage::RiderReleased { order }) => {
                self.advance(*order, TrackKind::RiderReleased).await
            }
            Incoming::Order(OrderMessage::Resync) | Incoming::Rider(RiderMessage::Resync) => {
                let id = self.order.id;
                // Bound first, so the connection is back in the pool before `adopt` takes one.
                let order = orders::by_id(&mut *self.state.db.conn().await?, id).await?;
                if let Some(order) = order {
                    self.adopt(order).await?;
                }
                Ok(Some(TrackKind::Snapshot))
            }
            Incoming::Rider(RiderMessage::Location { lat, lng, ts }) => {
                self.live.presence = Some(Presence {
                    position: LatLng::new(lat, lng),
                    seen_at: ts,
                });
                Ok(Some(TrackKind::Location))
            }
            Incoming::Rider(RiderMessage::Offline) => Ok(Some(TrackKind::RiderOffline)),
            Incoming::Rider(RiderMessage::RouteChanged) => {
                if let Some(rider_id) = self.order.rider_id {
                    let mut conn = self.state.db.conn().await?;
                    self.live.rider_orders =
                        orders::active_for_riders(&mut conn, &[rider_id]).await?;
                }
                Ok(None)
            }
        }
    }

    /// Ignores states the client has already seen: the snapshot may be newer than a message
    /// that was on its way when it was read.
    async fn advance(&mut self, order: Order, kind: TrackKind) -> AppResult<Option<TrackKind>> {
        if order.version <= self.order.version {
            return Ok(None);
        }
        self.adopt(order).await?;
        Ok(Some(kind))
    }

    async fn event(&self, kind: TrackKind) -> TrackEvent {
        let now = Utc::now();
        let eta = self.live.estimate(&self.state, &self.order, now).await;
        TrackEvent {
            kind,
            order_id: self.order.id,
            status: self.order.status,
            rider_id: self.order.rider_id,
            location: self.live.presence.map(|p| TrackLocation {
                lat: p.position.lat,
                lng: p.position.lng,
                updated_at: p.seen_at,
            }),
            eta_seconds: eta.map(|e| e.seconds),
            eta_at: eta.map(|e| e.at),
            eta_source: eta.and_then(|e| e.source),
            ts: now,
        }
    }
}

/// Follows an order until it is delivered or cancelled, or the service shuts down.
///
/// `updates` must have been opened before `order` was read; otherwise a change in between
/// would be lost.
pub async fn follow(
    state: AppState,
    updates: Subscription,
    order: Order,
) -> AppResult<impl Stream<Item = TrackEvent> + Send> {
    let mut tracker = Tracker {
        order_updates: updates,
        rider_updates: None,
        order: order.clone(),
        live: Live::NONE,
        state,
    };
    tracker.adopt(order).await?;
    Ok(stream! {
        yield tracker.event(TrackKind::Snapshot).await;
        while !tracker.order.status.is_terminal() {
            let Some(incoming) = tracker.next().await else { return };
            match tracker.apply(incoming).await {
                Ok(Some(kind)) => yield tracker.event(kind).await,
                Ok(None) => {}
                Err(error) => {
                    // The client reconnects and starts from a new snapshot.
                    tracing::error!(?error, "tracking stream failed");
                    return;
                }
            }
        }
    })
}
