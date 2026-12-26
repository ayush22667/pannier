use diesel_async::AsyncConnection;

use crate::{
    auth::password,
    db::accounts::{self, Account, NewAccount},
    errors::{ApiError, AppError, AppResult},
    state::AppState,
    types::{AccountId, LatLng, Role},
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

pub async fn register(state: &AppState, new: Registration) -> AppResult<Account> {
    let email = normalize_email(&new.email);
    let password_hash = password::hash(new.password).await?;
    let user = NewAccount {
        id: AccountId::new(),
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
            accounts::insert(conn, &user).await?;
            match new.role {
                Role::Customer => {
                    accounts::insert_customer(conn, user.id.into(), new.location).await?
                }
                Role::Restaurant => {
                    let at = new.location.ok_or_else(|| {
                        ApiError::field("location", "is required for a restaurant")
                    })?;
                    accounts::insert_restaurant(conn, user.id.into(), user.name, at).await?;
                }
                Role::Rider => {
                    let capacity = new
                        .capacity
                        .ok_or_else(|| ApiError::field("capacity", "is required for a rider"))?;
                    accounts::insert_rider(conn, user.id.into(), capacity).await?;
                }
                Role::Admin => return Err(ApiError::Forbidden.into()),
            }
            Ok::<_, AppError>(())
        })
        .await
        .map_err(AppError::into_report)?;

    Ok(Account {
        id: user.id,
        role: new.role,
        password_hash: None,
        email: Some(email),
        name: new.name,
    })
}

pub async fn login(state: &AppState, email: &str, password: String) -> AppResult<Account> {
    let user = accounts::by_email(&mut *state.db.conn().await?, &normalize_email(email)).await?;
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
