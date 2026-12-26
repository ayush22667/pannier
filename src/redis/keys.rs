use super::RedisHandle;
use crate::types::{OrderId, RiderId};

impl RedisHandle {
    pub(super) fn key(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }

    /// GEO set of current rider positions.
    pub(super) fn positions_key(&self) -> String {
        positions_key(&self.prefix)
    }

    /// Sorted set of rider ids scored by last ping, unix milliseconds.
    pub(super) fn last_seen_key(&self) -> String {
        last_seen_key(&self.prefix)
    }

    pub(super) fn dispatch_key(&self) -> String {
        self.key("dispatch")
    }

    pub(super) fn surge_key(&self, cell: &str) -> String {
        format!("{}surge:{cell}", self.prefix)
    }

    pub(super) fn route_key(&self, path: &str) -> String {
        format!("{}route:{path}", self.prefix)
    }

    /// The road's shape for the same path whose times are under [`Self::route_key`].
    pub(super) fn shape_key(&self, path: &str) -> String {
        format!("{}shape:{path}", self.prefix)
    }

    /// Present while the rider may hold an open offer.
    pub(super) fn offer_marker_key(&self, rider: RiderId) -> String {
        format!("{}offers:{rider}", self.prefix)
    }

    pub(super) fn bucket_key(&self, class: &str, principal: &str) -> String {
        format!("{}rl:{class}:{principal}", self.prefix)
    }

    pub(crate) fn order_channel(&self, id: OrderId) -> String {
        format!("{}order:{id}", self.prefix)
    }

    pub(crate) fn rider_channel(&self, id: RiderId) -> String {
        rider_channel(&self.prefix, id)
    }
}

// Free functions as well: the ping writer runs without a `RedisHandle`.

pub(super) fn positions_key(prefix: &str) -> String {
    format!("{prefix}riders:geo")
}

pub(super) fn last_seen_key(prefix: &str) -> String {
    format!("{prefix}riders:seen")
}

pub(super) fn rider_channel(prefix: &str, id: RiderId) -> String {
    format!("{prefix}rider:{id}")
}
