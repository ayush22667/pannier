use std::{fmt, io::Write, str::FromStr};

use diesel::{
    deserialize::{self, FromSql, FromSqlRow},
    expression::AsExpression,
    pg::{Pg, PgValue},
    serialize::{self, IsNull, Output, ToSql},
    sql_types::Text,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use utoipa::ToSchema;

/// An enum stored as `TEXT` and sent as the same literal. Input is case-insensitive.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, AsExpression, FromSqlRow, ToSchema)]
        #[diesel(sql_type = Text)]
        pub enum $name {
            $(#[schema(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = String;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|v| v.as_str().eq_ignore_ascii_case(s))
                    .ok_or_else(|| {
                        let expected: Vec<_> = Self::ALL.iter().map(|v| v.as_str()).collect();
                        format!("unknown value `{s}`, expected one of {}", expected.join(", "))
                    })
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
            }
        }

        impl ToSql<Text, Pg> for $name {
            fn to_sql<'b>(&'b self, out: &mut Output<'b, '_, Pg>) -> serialize::Result {
                out.write_all(self.as_str().as_bytes())?;
                Ok(IsNull::No)
            }
        }

        impl FromSql<Text, Pg> for $name {
            fn from_sql(bytes: PgValue<'_>) -> deserialize::Result<Self> {
                Ok(<String as FromSql<Text, Pg>>::from_sql(bytes)?.parse()?)
            }
        }
    };
}

text_enum!(Role {
    Customer = "customer",
    Restaurant = "restaurant",
    Rider = "rider",
    Admin = "admin",
});

impl Role {
    /// Whether this role is the one that makes a (legal) move.
    pub const fn can_move(self, from: OrderStatus, to: OrderStatus) -> bool {
        match self {
            Self::Admin => true,
            Self::Customer => {
                matches!(to, OrderStatus::Cancelled) && from.is_cancellable_by_parties()
            }
            Self::Restaurant => match to {
                OrderStatus::Accepted | OrderStatus::Ready => true,
                OrderStatus::Cancelled => from.is_cancellable_by_parties(),
                OrderStatus::Placed | OrderStatus::PickedUp | OrderStatus::Delivered => false,
            },
            Self::Rider => matches!(to, OrderStatus::PickedUp | OrderStatus::Delivered),
        }
    }
}

text_enum!(OrderStatus {
    Placed = "PLACED",
    Accepted = "ACCEPTED",
    Ready = "READY",
    PickedUp = "PICKED_UP",
    Delivered = "DELIVERED",
    Cancelled = "CANCELLED",
});

impl OrderStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Delivered | Self::Cancelled)
    }

    /// The order lifecycle. No wildcard on `self`, so a new status has to be placed in it.
    pub const fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Placed => matches!(next, Self::Accepted | Self::Cancelled),
            Self::Accepted => matches!(next, Self::Ready | Self::Cancelled),
            Self::Ready => matches!(next, Self::PickedUp | Self::Cancelled),
            Self::PickedUp => matches!(next, Self::Delivered),
            Self::Delivered | Self::Cancelled => false,
        }
    }

    /// Whether customers and restaurants may still cancel. Later on only an admin may.
    pub const fn is_cancellable_by_parties(self) -> bool {
        matches!(self, Self::Placed | Self::Accepted)
    }
}

text_enum!(PaymentStatus {
    Unpaid = "UNPAID",
    Paid = "PAID",
    Failed = "FAILED",
});

text_enum!(OfferStatus {
    Pending = "PENDING",
    Accepted = "ACCEPTED",
    Expired = "EXPIRED",
    Cancelled = "CANCELLED",
});

text_enum!(
    /// The stage that cost a late order the most time.
    DelayReason {
        None = "NONE",
        PaymentDelay = "PAYMENT_DELAY",
        RestaurantAcceptDelay = "RESTAURANT_ACCEPT_DELAY",
        RestaurantPrepDelay = "RESTAURANT_PREP_DELAY",
        NoRiderAvailable = "NO_RIDER_AVAILABLE",
        RiderOfferTimeouts = "RIDER_OFFER_TIMEOUTS",
        RiderPickupDelay = "RIDER_PICKUP_DELAY",
        RiderTransitDelay = "RIDER_TRANSIT_DELAY",
        RiderUnreachable = "RIDER_UNREACHABLE",
        Unknown = "UNKNOWN",
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_transitions_exist() {
        use OrderStatus::{Accepted, Cancelled, Delivered, PickedUp, Placed, Ready};
        let legal = [
            (Placed, Accepted),
            (Accepted, Ready),
            (Ready, PickedUp),
            (PickedUp, Delivered),
            (Placed, Cancelled),
            (Accepted, Cancelled),
            (Ready, Cancelled),
        ];
        for &from in OrderStatus::ALL {
            for &to in OrderStatus::ALL {
                assert_eq!(
                    from.can_transition_to(to),
                    legal.contains(&(from, to)),
                    "{from} -> {to}"
                );
            }
        }
    }

    #[test]
    fn each_role_makes_only_its_own_moves() {
        use OrderStatus::{Accepted, Cancelled, Delivered, PickedUp, Placed, Ready};
        let moves = |role: Role| -> Vec<_> {
            let all = OrderStatus::ALL.iter();
            all.flat_map(|&from| OrderStatus::ALL.iter().map(move |&to| (from, to)))
                .filter(|&(from, to)| from.can_transition_to(to) && role.can_move(from, to))
                .collect()
        };
        assert_eq!(
            moves(Role::Customer),
            [(Placed, Cancelled), (Accepted, Cancelled)]
        );
        assert_eq!(
            moves(Role::Restaurant),
            [
                (Placed, Accepted),
                (Placed, Cancelled),
                (Accepted, Ready),
                (Accepted, Cancelled)
            ]
        );
        assert_eq!(
            moves(Role::Rider),
            [(Ready, PickedUp), (PickedUp, Delivered)]
        );
        assert_eq!(moves(Role::Admin).len(), 7);
    }
}
