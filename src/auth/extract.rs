use axum::{
    extract::{FromRequestParts, Query},
    http::{HeaderMap, header, request::Parts},
};
use serde::Deserialize;

use crate::{
    errors::{ApiError, AppError},
    state::AppState,
    types::{AccountId, RiderId, Role},
};

/// The authenticated caller, taken from the bearer token without a database lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthUser {
    pub id: AccountId,
    pub role: Role,
}

impl AuthUser {
    pub fn is_admin(self) -> bool {
        self.role == Role::Admin
    }

    /// Admin passes every role check.
    pub fn require(self, role: Role) -> Result<(), ApiError> {
        if self.role == role || self.is_admin() {
            Ok(())
        } else {
            Err(ApiError::Forbidden)
        }
    }

    /// The caller is the rider the path names.
    pub fn require_rider(self, id: RiderId) -> Result<(), ApiError> {
        self.require(Role::Rider)?;
        if id == self.id || self.is_admin() {
            Ok(())
        } else {
            Err(ApiError::Forbidden)
        }
    }
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|token| !token.is_empty())
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = bearer(&parts.headers).ok_or(ApiError::Unauthenticated)?;
        Ok(state.jwt.verify(token)?)
    }
}

/// Like [`AuthUser`], but also reads `?token=`: browsers cannot set headers on `EventSource`.
pub struct TrackAuth(pub AuthUser);

#[derive(Deserialize)]
struct TokenQuery {
    #[serde(alias = "access_token")]
    token: Option<String>,
}

impl FromRequestParts<AppState> for TrackAuth {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if let Some(token) = bearer(&parts.headers) {
            return Ok(Self(state.jwt.verify(token)?));
        }
        let token = Query::<TokenQuery>::try_from_uri(&parts.uri)
            .ok()
            .and_then(|query| query.0.token)
            .ok_or(ApiError::Unauthenticated)?;
        Ok(Self(state.jwt.verify(&token)?))
    }
}
