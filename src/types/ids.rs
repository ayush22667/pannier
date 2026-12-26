use std::{fmt, str::FromStr};

use diesel::{
    deserialize::{self, FromSql, FromSqlRow},
    expression::AsExpression,
    pg::{Pg, PgValue},
    serialize::{self, Output, ToSql},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use utoipa::ToSchema;
use uuid::Uuid;

use super::Role;

/// Ids are UUIDv7 in Postgres and `<prefix>_<32 hex digits>` everywhere they are text: the API,
/// tokens, Redis. The prefix is optional when reading, but a different one is refused.
macro_rules! id_type {
    ($($name:ident, $prefix:literal, $example:literal);+ $(;)?) => {$(
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
            AsExpression, FromSqlRow, ToSchema,
        )]
        #[diesel(sql_type = diesel::sql_types::Uuid)]
        #[schema(value_type = String, example = $example)]
        pub struct $name(Uuid);

        impl $name {
            /// Time-ordered, so primary-key inserts stay append-mostly.
            #[allow(clippy::new_without_default)]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }

            pub const fn as_uuid(&self) -> &Uuid {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "_{}"), self.0.simple())
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                s.strip_prefix(concat!($prefix, "_"))
                    .unwrap_or(s)
                    .parse()
                    .map(Self)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                String::deserialize(d)?.parse().map_err(de::Error::custom)
            }
        }

        impl ToSql<diesel::sql_types::Uuid, Pg> for $name {
            fn to_sql<'b>(&'b self, out: &mut Output<'b, '_, Pg>) -> serialize::Result {
                <Uuid as ToSql<diesel::sql_types::Uuid, Pg>>::to_sql(&self.0, out)
            }
        }

        impl FromSql<diesel::sql_types::Uuid, Pg> for $name {
            fn from_sql(bytes: PgValue<'_>) -> deserialize::Result<Self> {
                <Uuid as FromSql<diesel::sql_types::Uuid, Pg>>::from_sql(bytes).map(Self)
            }
        }
    )+};
}

id_type! {
    AccountId, "account", "account_0193f1a07c1e7a529d0e3a5a0b6f2c12";
    CustomerId, "customer", "customer_0193f1a07c1e7a529d0e3a5a0b6f2c12";
    RestaurantId, "restaurant", "restaurant_0193f1a07c1e7a529d0e3a5a0b6f2c14";
    RiderId, "rider", "rider_0193f1a07c1e7a529d0e3a5a0b6f2c15";
    OrderId, "order", "order_0193f1a07c1e7a529d0e3a5a0b6f2c11";
    OfferId, "offer", "offer_0193f1a07c1e7a529d0e3a5a0b6f2c13";
}

/// A customer, restaurant or rider has the same id as the account it logs in with.
macro_rules! role_id {
    ($($name:ident),+) => {$(
        impl From<AccountId> for $name {
            fn from(id: AccountId) -> Self {
                Self(id.0)
            }
        }

        impl PartialEq<AccountId> for $name {
            fn eq(&self, other: &AccountId) -> bool {
                self.0 == other.0
            }
        }
    )+};
}

role_id!(CustomerId, RestaurantId, RiderId);

impl AccountId {
    /// The id as the API shows it, prefixed with the account's role: `rider_…`.
    pub fn text(self, role: Role) -> String {
        format!("{role}_{}", self.0.simple())
    }

    /// Reads what [`Self::text`] wrote for the same role.
    pub fn from_text(text: &str, role: Role) -> Option<Self> {
        text.strip_prefix(&role.to_string())?
            .strip_prefix('_')?
            .parse()
            .ok()
            .map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = "0193f1a0-7c1e-7a52-9d0e-3a5a0b6f2c11";
    const TEXT: &str = "order_0193f1a07c1e7a529d0e3a5a0b6f2c11";

    #[test]
    fn ids_are_written_with_their_prefix() {
        let id: OrderId = TEXT.parse().unwrap();
        assert_eq!(id.to_string(), TEXT);
        assert_eq!(id.as_uuid().to_string(), RAW);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{TEXT}\""));
        assert_eq!(serde_json::from_str::<OrderId>(&json).unwrap(), id);
    }

    #[test]
    fn a_bare_uuid_is_read_but_another_prefix_is_not() {
        assert_eq!(RAW.parse::<OrderId>().unwrap().to_string(), TEXT);
        assert!(TEXT.parse::<OfferId>().is_err());
        assert!(TEXT.parse::<RiderId>().is_err());
        for text in [
            "",
            "order_",
            "order_order_0193f1a07c1e7a529d0e3a5a0b6f2c11",
            "nope",
        ] {
            assert!(text.parse::<OrderId>().is_err(), "{text}");
        }
    }

    #[test]
    fn an_account_id_reads_as_the_id_of_its_role() {
        let id = AccountId::new();
        assert_eq!(id.text(Role::Rider), RiderId::from(id).to_string());
        assert_eq!(id.text(Role::Customer), CustomerId::from(id).to_string());
        assert_eq!(
            id.text(Role::Restaurant),
            RestaurantId::from(id).to_string()
        );
        let text = id.text(Role::Rider);
        assert_eq!(AccountId::from_text(&text, Role::Rider), Some(id));
        assert_eq!(AccountId::from_text(&text, Role::Customer), None);
    }
}
