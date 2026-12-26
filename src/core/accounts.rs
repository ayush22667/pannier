use diesel_async::AsyncConnection;

use crate::{
    auth::password,
    db::users::{self, NewUser, User},
    errors::{ApiError, AppError, AppResult},
    state::AppState,
    types::{LatLng, Role, UserId},
};

pub struct Registration {
    pub email: String,
    pub password: String,
    pub name: String,
    pub role: Role,
    pub location: Option<LatLng>,
    /// Riders only.
    pub capacity: Option<i32>,
}

pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

pub async fn register(state: &AppState, new: Registration) -> AppResult<User> {
    let email = normalize_email(&new.email);
    let password_hash = password::hash(new.password).await?;
    let user = NewUser {
        id: UserId::new(),
        role: new.role,
        email: Some(&email),
        password_hash: Some(&password_hash),
        name: &new.name,
    };

    state
        .db
        .conn()
        .await?
        .transaction(async |conn| {
            users::insert(conn, &user).await?;
            match new.role {
                Role::Customer => users::insert_customer(conn, user.id, new.location).await?,
                Role::Restaurant => {
                    let at = new.location.ok_or_else(|| {
                        ApiError::field("location", "is required for a restaurant")
                    })?;
                    users::insert_restaurant(conn, user.id, user.name, at).await?;
                }
                Role::Rider => {
                    let capacity = new
                        .capacity
                        .ok_or_else(|| ApiError::field("capacity", "is required for a rider"))?;
                    users::insert_rider(conn, user.id, capacity).await?;
                }
                Role::Admin => return Err(ApiError::Forbidden.into()),
            }
            Ok::<_, AppError>(())
        })
        .await
        .map_err(AppError::into_report)?;

    Ok(User {
        id: user.id,
        role: new.role,
        password_hash: None,
        email: Some(email),
        name: new.name,
    })
}

pub async fn login(state: &AppState, email: &str, password: String) -> AppResult<User> {
    let user = users::by_email(&mut *state.db.conn().await?, &normalize_email(email)).await?;
    let (user, stored) = match user {
        Some(mut user) => {
            let stored = user.password_hash.take();
            (Some(user), stored)
        }
        None => (None, None),
    };
    let matches = password::verify(password, stored).await?;
    user.filter(|_| matches)
        .ok_or_else(|| ApiError::InvalidCredentials.into())
}
