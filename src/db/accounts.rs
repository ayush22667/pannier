use diesel::{dsl::sql, prelude::*, sql_types::Double};
use diesel_async::RunQueryDsl;

use super::{
    PgConn,
    schema::{accounts, customers, restaurants, riders},
};
use crate::{
    errors::{ApiError, AppResult, DbResultExt},
    types::{AccountId, CustomerId, LatLng, RestaurantId, RiderId, Role},
};

#[derive(Debug, Queryable, Selectable)]
#[diesel(table_name = accounts, check_for_backend(diesel::pg::Pg))]
pub struct Account {
    pub id: AccountId,
    pub role: Role,
    pub email: Option<String>,
    pub password_hash: Option<String>,
    pub name: String,
}

#[derive(Insertable)]
#[diesel(table_name = accounts)]
pub struct NewAccount<'a> {
    pub id: AccountId,
    pub role: Role,
    pub email: Option<&'a str>,
    pub password_hash: Option<&'a str>,
    pub name: &'a str,
}

/// Fails with `EmailTaken` when the email is already registered.
pub async fn insert(conn: &mut PgConn, user: &NewAccount<'_>) -> AppResult<()> {
    let inserted = diesel::insert_into(accounts::table)
        .values(user)
        .on_conflict(accounts::email)
        .do_nothing()
        .execute(conn)
        .await
        .db()?;
    if inserted == 0 {
        return Err(ApiError::EmailTaken.into());
    }
    Ok(())
}

pub async fn upsert_admin(conn: &mut PgConn, email: &str, password_hash: &str) -> AppResult<()> {
    diesel::insert_into(accounts::table)
        .values(NewAccount {
            id: AccountId::new(),
            role: Role::Admin,
            email: Some(email),
            password_hash: Some(password_hash),
            name: "admin",
        })
        .on_conflict(accounts::email)
        .do_update()
        .set((
            accounts::role.eq(Role::Admin),
            accounts::password_hash.eq(password_hash),
        ))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

pub async fn insert_customer(
    conn: &mut PgConn,
    id: CustomerId,
    at: Option<LatLng>,
) -> AppResult<()> {
    diesel::insert_into(customers::table)
        .values((
            customers::id.eq(id),
            customers::lat.eq(at.map(|p| p.lat)),
            customers::lng.eq(at.map(|p| p.lng)),
        ))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

pub async fn insert_restaurant(
    conn: &mut PgConn,
    id: RestaurantId,
    name: &str,
    at: LatLng,
) -> AppResult<()> {
    diesel::insert_into(restaurants::table)
        .values((
            restaurants::id.eq(id),
            restaurants::name.eq(name),
            restaurants::lat.eq(at.lat),
            restaurants::lng.eq(at.lng),
        ))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

pub async fn insert_rider(conn: &mut PgConn, id: RiderId, capacity: i32) -> AppResult<()> {
    diesel::insert_into(riders::table)
        .values((riders::id.eq(id), riders::capacity.eq(capacity)))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

pub async fn by_email(conn: &mut PgConn, email: &str) -> AppResult<Option<Account>> {
    accounts::table
        .filter(accounts::email.eq(email))
        .select(Account::as_select())
        .first(conn)
        .await
        .optional()
        .db()
}

pub async fn by_id(conn: &mut PgConn, id: AccountId) -> AppResult<Option<Account>> {
    accounts::table
        .find(id)
        .select(Account::as_select())
        .first(conn)
        .await
        .optional()
        .db()
}

/// Bulk-creates password-less actors of one role, with their role rows.
pub async fn insert_actors(
    conn: &mut PgConn,
    role: Role,
    actors: &[(AccountId, LatLng)],
    rider_capacity: i32,
) -> AppResult<()> {
    if actors.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = (1..=actors.len())
        .map(|n| format!("eval-{role}-{n}"))
        .collect();
    let accounts: Vec<NewAccount<'_>> = actors
        .iter()
        .zip(&names)
        .map(|((id, _), name)| NewAccount {
            id: *id,
            role,
            email: None,
            password_hash: None,
            name,
        })
        .collect();
    diesel::insert_into(accounts::table)
        .values(&accounts)
        .execute(conn)
        .await
        .db()?;

    match role {
        Role::Customer => {
            let rows: Vec<_> = actors
                .iter()
                .map(|(id, at)| {
                    (
                        customers::id.eq(id),
                        customers::lat.eq(at.lat),
                        customers::lng.eq(at.lng),
                    )
                })
                .collect();
            diesel::insert_into(customers::table)
                .values(rows)
                .execute(conn)
                .await
        }
        Role::Restaurant => {
            let rows: Vec<_> = actors
                .iter()
                .zip(&names)
                .map(|((id, at), name)| {
                    (
                        restaurants::id.eq(id),
                        restaurants::name.eq(name),
                        restaurants::lat.eq(at.lat),
                        restaurants::lng.eq(at.lng),
                    )
                })
                .collect();
            diesel::insert_into(restaurants::table)
                .values(rows)
                .execute(conn)
                .await
        }
        Role::Rider => {
            let rows: Vec<_> = actors
                .iter()
                .map(|(id, _)| (riders::id.eq(id), riders::capacity.eq(rider_capacity)))
                .collect();
            diesel::insert_into(riders::table)
                .values(rows)
                .execute(conn)
                .await
        }
        Role::Admin => Ok(0),
    }
    .db()?;
    Ok(())
}

pub async fn restaurant_location(conn: &mut PgConn, id: RestaurantId) -> AppResult<Option<LatLng>> {
    let at: Option<(f64, f64)> = restaurants::table
        .find(id)
        .select((restaurants::lat, restaurants::lng))
        .first(conn)
        .await
        .optional()
        .db()?;
    Ok(at.map(|(lat, lng)| LatLng::new(lat, lng)))
}

#[derive(Debug, Queryable, Selectable)]
#[diesel(table_name = riders, check_for_backend(diesel::pg::Pg))]
pub struct Rider {
    pub capacity: i32,
    pub active_load: i32,
}

pub async fn rider(conn: &mut PgConn, id: RiderId) -> AppResult<Option<Rider>> {
    riders::table
        .find(id)
        .select(Rider::as_select())
        .first(conn)
        .await
        .optional()
        .db()
}

/// A restaurant as customers see it when choosing where to order.
#[derive(Debug, Queryable)]
pub struct Restaurant {
    pub id: RestaurantId,
    pub name: String,
    pub lat: f64,
    pub lng: f64,
}

/// The restaurants nearest to `near`, closest first, at most `limit`. The newest wins a tie.
/// They come from a square reaching `radius_m` each way, so its corners lie farther out.
///
/// Distance is compared on a flat map of the neighbourhood, which orders places correctly at
/// city scale and needs no geometry extension.
pub async fn restaurants_near(
    conn: &mut PgConn,
    near: LatLng,
    radius_m: f64,
    limit: u32,
) -> AppResult<Vec<Restaurant>> {
    let south_west = near.offset_m(-radius_m, -radius_m);
    let north_east = near.offset_m(radius_m, radius_m);
    // A degree of longitude is shorter than one of latitude by this factor.
    let shrink = near.lat.to_radians().cos();
    let flat_distance = sql::<Double>("power(lat - ")
        .bind::<Double, _>(near.lat)
        .sql(", 2) + power((lng - ")
        .bind::<Double, _>(near.lng)
        .sql(") * ")
        .bind::<Double, _>(shrink)
        .sql(", 2)");
    restaurants::table
        .filter(restaurants::lat.between(south_west.lat, north_east.lat))
        .filter(restaurants::lng.between(south_west.lng, north_east.lng))
        .order((flat_distance, restaurants::id.desc()))
        .limit(i64::from(limit))
        .select((
            restaurants::id,
            restaurants::name,
            restaurants::lat,
            restaurants::lng,
        ))
        .load(conn)
        .await
        .db()
}
