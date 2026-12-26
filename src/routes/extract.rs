use axum::{
    body::Bytes,
    extract::{FromRequest, FromRequestParts, Path, Query, Request},
    http::{StatusCode, request::Parts},
    response::IntoResponse,
};
use serde::de::DeserializeOwned;
use validator::Validate;

use crate::{
    errors::{ApiError, AppError},
    types::{OfferId, OrderId, RiderId},
};

/// Raw request body, with the size limit reported in the common error format.
pub struct RawBody(pub Bytes);

impl<S: Send + Sync> FromRequest<S> for RawBody {
    type Rejection = AppError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        Bytes::from_request(request, state)
            .await
            .map(Self)
            .map_err(|rejection| {
                let message = rejection.body_text();
                match rejection.into_response().status() {
                    StatusCode::PAYLOAD_TOO_LARGE => ApiError::PayloadTooLarge.into(),
                    _ => ApiError::InvalidJson(message).into(),
                }
            })
    }
}

/// Parses and validates a JSON body. The `Content-Type` header is not checked.
pub fn parse<T: DeserializeOwned + Validate>(body: &[u8]) -> Result<T, ApiError> {
    // Postgres can store NUL in neither TEXT nor JSONB.
    if body.windows(6).any(|window| window == br"\u0000") {
        return Err(ApiError::InvalidJson(
            "NUL characters are not supported".to_owned(),
        ));
    }
    let value: T =
        serde_json::from_slice(body).map_err(|error| ApiError::InvalidJson(error.to_string()))?;
    value.validate()?;
    Ok(value)
}

pub struct ValidatedJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned + Validate> FromRequest<S> for ValidatedJson<T> {
    type Rejection = AppError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let RawBody(body) = RawBody::from_request(request, state).await?;
        Ok(Self(parse(&body)?))
    }
}

/// Path parameters whose parse failure means "that resource does not exist".
pub trait PathParams: DeserializeOwned + Send {
    const NOT_FOUND: ApiError;
}

impl PathParams for OrderId {
    const NOT_FOUND: ApiError = ApiError::OrderNotFound;
}

impl PathParams for RiderId {
    const NOT_FOUND: ApiError = ApiError::RiderNotFound;
}

impl PathParams for (RiderId, OfferId) {
    const NOT_FOUND: ApiError = ApiError::OfferNotFound;
}

pub struct ApiPath<T>(pub T);

impl<S: Send + Sync, T: PathParams> FromRequestParts<S> for ApiPath<T> {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(value)) => Ok(Self(value)),
            Err(_) => Err(T::NOT_FOUND.into()),
        }
    }
}

pub struct ValidatedQuery<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned + Validate> FromRequestParts<S> for ValidatedQuery<T> {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let Query(value) = Query::<T>::try_from_uri(&parts.uri)
            .map_err(|rejection| ApiError::field("query", rejection.body_text()))?;
        value.validate().map_err(ApiError::from)?;
        Ok(Self(value))
    }
}
