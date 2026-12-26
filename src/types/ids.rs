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
    UserId, "user", "user_0193f1a07c1e7a529d0e3a5a0b6f2c12";
    OrderId, "order", "order_0193f1a07c1e7a529d0e3a5a0b6f2c11";
    OfferId, "offer", "offer_0193f1a07c1e7a529d0e3a5a0b6f2c13";
}

/// A rider is a user; the id is the same value.
pub type RiderId = UserId;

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
        assert!(TEXT.parse::<UserId>().is_err());
        for text in [
            "",
            "order_",
            "order_order_0193f1a07c1e7a529d0e3a5a0b6f2c11",
            "nope",
        ] {
            assert!(text.parse::<OrderId>().is_err(), "{text}");
        }
    }
}
