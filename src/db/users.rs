use diesel::prelude::*;
use diesel_async::RunQueryDsl;

use super::{
    PgConn,
    schema::{customers, restaurants, riders, users},
};
use crate::{
    errors::{ApiError, AppResult, DbResultExt},
    types::{LatLng, RiderId, Role, UserId},
};

#[derive(Debug, Queryable, Selectable)]
#[diesel(table_name = users, check_for_backend(diesel::pg::Pg))]
pub struct User {
    pub id: UserId,
    pub role: Role,
    pub email: Option<String>,
    pub password_hash: Option<String>,
    pub name: String,
}

#[derive(Insertable)]
#[diesel(table_name = users)]
pub struct NewUser<'a> {
    pub id: UserId,
    pub role: Role,
    pub email: Option<&'a str>,
    pub password_hash: Option<&'a str>,
    pub name: &'a str,
}

/// Fails with `EmailTaken` when the email is already registered.
pub async fn insert(conn: &mut PgConn, user: &NewUser<'_>) -> AppResult<()> {
    let inserted = diesel::insert_into(users::table)
        .values(user)
        .on_conflict(users::email)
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
    diesel::insert_into(users::table)
        .values(NewUser {
            id: UserId::new(),
            role: Role::Admin,
            email: Some(email),
            password_hash: Some(password_hash),
            name: "admin",
        })
        .on_conflict(users::email)
        .do_update()
        .set((
            users::role.eq(Role::Admin),
            users::password_hash.eq(password_hash),
        ))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

pub async fn insert_customer(conn: &mut PgConn, id: UserId, at: Option<LatLng>) -> AppResult<()> {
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
    id: UserId,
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

pub async fn by_email(conn: &mut PgConn, email: &str) -> AppResult<Option<User>> {
    users::table
        .filter(users::email.eq(email))
        .select(User::as_select())
        .first(conn)
        .await
        .optional()
        .db()
}

pub async fn by_id(conn: &mut PgConn, id: UserId) -> AppResult<Option<User>> {
    users::table
        .find(id)
        .select(User::as_select())
        .first(conn)
        .await
        .optional()
        .db()
}

/// Bulk-creates password-less actors of one role, with their role rows.
pub async fn insert_actors(
    conn: &mut PgConn,
    role: Role,
    actors: &[(UserId, LatLng)],
    rider_capacity: i32,
) -> AppResult<()> {
    if actors.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = (1..=actors.len())
        .map(|n| format!("eval-{role}-{n}"))
        .collect();
    let accounts: Vec<NewUser<'_>> = actors
        .iter()
        .zip(&names)
        .map(|((id, _), name)| NewUser {
            id: *id,
            role,
            email: None,
            password_hash: None,
            name,
        })
        .collect();
    diesel::insert_into(users::table)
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

pub async fn restaurant_location(conn: &mut PgConn, id: UserId) -> AppResult<Option<LatLng>> {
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
