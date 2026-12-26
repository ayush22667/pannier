use std::sync::Arc;

use chrono::Utc;
use error_stack::ResultExt;
use jsonwebtoken::{
    Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode, errors::ErrorKind,
};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};

use super::AuthUser;
use crate::{
    errors::{ApiError, AppResult},
    settings::Auth,
    types::{AccountId, Role},
};

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    sub: String,
    role: Role,
    iat: i64,
    exp: i64,
    iss: String,
}

/// Issues and verifies HS256 access tokens.
#[derive(Clone)]
pub struct JwtKeys(Arc<Inner>);

struct Inner {
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
    issuer: String,
    ttl_secs: i64,
}

impl JwtKeys {
    pub fn new(settings: &Auth) -> AppResult<Self> {
        let secret = settings.jwt_secret.expose_secret().as_bytes();
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_issuer(&[&settings.issuer]);
        validation.leeway = 30;
        Ok(Self(Arc::new(Inner {
            encoding: EncodingKey::from_secret(secret).change_context(ApiError::Internal)?,
            decoding: DecodingKey::from_secret(secret).change_context(ApiError::Internal)?,
            validation,
            issuer: settings.issuer.clone(),
            ttl_secs: i64::try_from(settings.token_ttl_secs).change_context(ApiError::Internal)?,
        })))
    }

    pub fn issue(&self, id: AccountId, role: Role) -> AppResult<String> {
        let iat = Utc::now().timestamp();
        let claims = Claims {
            sub: id.text(role),
            role,
            iat,
            exp: iat + self.0.ttl_secs,
            iss: self.0.issuer.clone(),
        };
        encode(&Header::new(Algorithm::HS256), &claims, &self.0.encoding)
            .change_context(ApiError::Internal)
    }

    pub fn verify(&self, token: &str) -> Result<AuthUser, ApiError> {
        let claims = decode::<Claims>(token, &self.0.decoding, &self.0.validation)
            .map_err(|error| match error.kind() {
                ErrorKind::ExpiredSignature => ApiError::TokenExpired,
                _ => ApiError::InvalidToken,
            })?
            .claims;
        let id = AccountId::from_text(&claims.sub, claims.role).ok_or(ApiError::InvalidToken)?;
        Ok(AuthUser {
            id,
            role: claims.role,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn keys(secret: &str, ttl: i64) -> JwtKeys {
        let mut auth = Settings::defaults().unwrap().auth;
        auth.jwt_secret = secret.into();
        let mut keys = JwtKeys::new(&auth).unwrap();
        Arc::get_mut(&mut keys.0).unwrap().ttl_secs = ttl;
        keys
    }

    #[test]
    fn expired_and_forged_tokens_are_told_apart() {
        let ours = keys("0123456789abcdef0123456789abcdef", 60);
        let id = AccountId::new();
        let user = ours.verify(&ours.issue(id, Role::Rider).unwrap()).unwrap();
        assert_eq!((user.id, user.role), (id, Role::Rider));

        let expired = keys("0123456789abcdef0123456789abcdef", -31);
        let token = expired.issue(id, Role::Rider).unwrap();
        assert_eq!(ours.verify(&token).unwrap_err(), ApiError::TokenExpired);

        let other = keys("ffffffffffffffffffffffffffffffff", 60);
        let token = other.issue(id, Role::Admin).unwrap();
        assert_eq!(ours.verify(&token).unwrap_err(), ApiError::InvalidToken);
        assert_eq!(ours.verify("junk").unwrap_err(), ApiError::InvalidToken);
    }
}
