use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use error_stack::ResultExt;
use tokio::task::spawn_blocking;

use crate::errors::{ApiError, AppResult};

/// Argon2id with the crate defaults. Runs off the async runtime.
pub async fn hash(password: String) -> AppResult<String> {
    spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|hash| hash.to_string())
    })
    .await
    .change_context(ApiError::Internal)?
    .change_context(ApiError::Internal)
}

/// Checks a password. With no stored hash it still does the work, so response time does
/// not reveal which emails exist.
pub async fn verify(password: String, stored: Option<String>) -> AppResult<bool> {
    let Some(stored) = stored else {
        hash(password).await?;
        return Ok(false);
    };
    spawn_blocking(move || {
        let parsed = PasswordHash::new(&stored).change_context(ApiError::Internal)?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    })
    .await
    .change_context(ApiError::Internal)?
}
