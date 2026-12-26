use std::fmt;

use diesel::{
    deserialize::{self, FromSql, FromSqlRow},
    expression::AsExpression,
    pg::{Pg, PgValue},
    serialize::{self, Output, ToSql},
    sql_types::BigInt,
};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, Visitor},
};
use utoipa::ToSchema;

const MAX_UNITS: f64 = 1e9;

/// An amount in hundredths of the client's unit.
///
/// On the wire it is a plain number: `240`, `199.5`. The number a client reads in `total`
/// is the number it must send back as the webhook `amount`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, AsExpression, FromSqlRow, ToSchema,
)]
#[diesel(sql_type = BigInt)]
#[schema(value_type = f64, example = 240)]
pub struct Money(i64);

impl Money {
    pub const fn from_cents(cents: i64) -> Self {
        Self(cents)
    }

    pub const fn cents(self) -> i64 {
        self.0
    }

    pub fn checked_mul(self, qty: u32) -> Option<Self> {
        self.0.checked_mul(i64::from(qty)).map(Self)
    }

    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(Self)
    }

    fn from_units(units: f64) -> Result<Self, &'static str> {
        if !(0.0..=MAX_UNITS).contains(&units) {
            return Err("amount must be between 0 and 1000000000");
        }
        let cents = units * 100.0;
        // `units` carries at most a few ulps of representation error; more than that means
        // the client sent a third decimal.
        let tolerance = (cents * 4.0 * f64::EPSILON).max(1e-6);
        if (cents - cents.round()).abs() > tolerance {
            return Err("amount must have at most two decimal places");
        }
        #[allow(clippy::cast_possible_truncation)] // bounded by MAX_UNITS above
        Ok(Self(cents.round() as i64))
    }
}

impl ToSql<BigInt, Pg> for Money {
    fn to_sql<'b>(&'b self, out: &mut Output<'b, '_, Pg>) -> serialize::Result {
        <i64 as ToSql<BigInt, Pg>>::to_sql(&self.0, out)
    }
}

impl FromSql<BigInt, Pg> for Money {
    fn from_sql(bytes: PgValue<'_>) -> deserialize::Result<Self> {
        <i64 as FromSql<BigInt, Pg>>::from_sql(bytes).map(Self)
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:02}", self.0 / 100, (self.0 % 100).abs())
    }
}

impl Serialize for Money {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.0 % 100 == 0 {
            s.serialize_i64(self.0 / 100)
        } else {
            #[allow(clippy::cast_precision_loss)] // amounts are far below 2^53
            s.serialize_f64(self.0 as f64 / 100.0)
        }
    }
}

impl<'de> Deserialize<'de> for Money {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct AmountVisitor;

        impl Visitor<'_> for AmountVisitor {
            type Value = Money;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a non-negative amount with at most two decimal places")
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Money, E> {
                #[allow(clippy::cast_precision_loss)] // out-of-range values are rejected anyway
                Money::from_units(v as f64).map_err(E::custom)
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Money, E> {
                #[allow(clippy::cast_precision_loss)]
                Money::from_units(v as f64).map_err(E::custom)
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Money, E> {
                Money::from_units(v).map_err(E::custom)
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Money, E> {
                let units = v.trim().parse().map_err(E::custom)?;
                Money::from_units(units).map_err(E::custom)
            }
        }

        d.deserialize_any(AmountVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Result<Money, serde_json::Error> {
        serde_json::from_str(json)
    }

    #[test]
    fn what_a_client_sends_is_what_it_reads_back() {
        for text in ["0", "240", "199.5", "0.07", "19.99", "99999999.99"] {
            let money = parse(text).unwrap();
            assert_eq!(serde_json::to_string(&money).unwrap(), text);
        }
        assert_eq!(parse("240.0").unwrap(), parse("240").unwrap());
        assert_eq!(parse("\"240.00\"").unwrap(), parse("240").unwrap());
    }

    #[test]
    fn amounts_that_cannot_be_represented_are_rejected() {
        for text in ["1.005", "-1", "1e10", "\"abc\"", "\"NaN\"", "null", "true"] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
