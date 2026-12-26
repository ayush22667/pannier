//! The one error format every non-2xx response uses.

use std::collections::BTreeMap;

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use error_stack::{Report, ResultExt};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;
use validator::{ValidationErrors, ValidationErrorsKind};

use crate::types::OrderStatus;

pub type AppResult<T> = Result<T, Report<ApiError>>;
pub type FieldErrors = BTreeMap<String, Vec<String>>;

tokio::task_local! {
    /// Set by the request middleware so error bodies can carry the request id.
    pub static REQUEST_ID: String;
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ApiError {
    #[error("{0}")]
    InvalidJson(String),
    #[error("X-Signature must look like t=<unix seconds>,v1=<hex hmac-sha256>")]
    WebhookSignatureHeaderInvalid,

    #[error("authentication is required")]
    Unauthenticated,
    #[error("the access token is invalid")]
    InvalidToken,
    #[error("the access token has expired")]
    TokenExpired,
    #[error("email or password is incorrect")]
    InvalidCredentials,
    #[error("webhook signature does not match")]
    WebhookSignatureInvalid,

    #[error("you are not allowed to do this")]
    Forbidden,

    #[error("no such route")]
    NotFound,
    #[error("order not found")]
    OrderNotFound,
    #[error("rider not found")]
    RiderNotFound,
    #[error("restaurant not found")]
    RestaurantNotFound,
    #[error("offer not found")]
    OfferNotFound,
    #[error("this route does not support that method")]
    MethodNotAllowed,

    #[error("cannot move order from {from} to {to}")]
    OrderInvalidTransition { from: OrderStatus, to: OrderStatus },
    #[error("the order must be paid before it can be accepted")]
    OrderPaymentRequired,
    #[error("no rider is assigned to this order")]
    OrderNoRiderAssigned,
    #[error("the order is no longer waiting for a rider")]
    OrderNotAssignable,
    #[error("the offer is no longer open")]
    OfferNotPending,
    #[error("the rider is already carrying as many orders as they can")]
    RiderAtCapacity,
    #[error("an account with this email already exists")]
    EmailTaken,
    #[error("this event was already received, and was not applied again")]
    WebhookEventReplayed,
    #[error("a simulation is already running")]
    SimulationRunning,

    #[error("the request body is too large")]
    PayloadTooLarge,

    #[error("request validation failed")]
    ValidationFailed(FieldErrors),
    #[error("this idempotency key was already used with a different request")]
    IdempotencyKeyReused,
    #[error("payment amount does not match the order total")]
    PaymentAmountMismatch,

    #[error("too many requests")]
    RateLimited { retry_after_secs: u64 },

    #[error("internal error")]
    Internal,
    #[error("a dependency is unavailable")]
    ServiceUnavailable,
    #[error("the request timed out")]
    RequestTimeout,
}

impl ApiError {
    /// A validation failure for a single field.
    pub fn field(name: &str, message: impl Into<String>) -> Self {
        Self::ValidationFailed(BTreeMap::from([(name.to_owned(), vec![message.into()])]))
    }

    pub const fn status(&self) -> StatusCode {
        self.parts().0
    }

    pub const fn code(&self) -> &'static str {
        self.parts().1
    }

    const fn parts(&self) -> (StatusCode, &'static str) {
        match self {
            Self::InvalidJson(_) => (StatusCode::BAD_REQUEST, "INVALID_JSON"),
            // Not a 400: without a readable signature the sender is simply not authenticated.
            Self::WebhookSignatureHeaderInvalid => {
                (StatusCode::UNAUTHORIZED, "WEBHOOK_SIGNATURE_HEADER_INVALID")
            }
            Self::Unauthenticated => (StatusCode::UNAUTHORIZED, "UNAUTHENTICATED"),
            Self::InvalidToken => (StatusCode::UNAUTHORIZED, "INVALID_TOKEN"),
            Self::TokenExpired => (StatusCode::UNAUTHORIZED, "TOKEN_EXPIRED"),
            Self::InvalidCredentials => (StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS"),
            Self::WebhookSignatureInvalid => {
                (StatusCode::UNAUTHORIZED, "WEBHOOK_SIGNATURE_INVALID")
            }
            Self::Forbidden => (StatusCode::FORBIDDEN, "FORBIDDEN"),
            Self::NotFound => (StatusCode::NOT_FOUND, "NOT_FOUND"),
            Self::OrderNotFound => (StatusCode::NOT_FOUND, "ORDER_NOT_FOUND"),
            Self::RiderNotFound => (StatusCode::NOT_FOUND, "RIDER_NOT_FOUND"),
            Self::RestaurantNotFound => (StatusCode::NOT_FOUND, "RESTAURANT_NOT_FOUND"),
            Self::OfferNotFound => (StatusCode::NOT_FOUND, "OFFER_NOT_FOUND"),
            Self::MethodNotAllowed => (StatusCode::METHOD_NOT_ALLOWED, "METHOD_NOT_ALLOWED"),
            Self::OrderInvalidTransition { .. } => {
                (StatusCode::CONFLICT, "ORDER_INVALID_TRANSITION")
            }
            Self::OrderPaymentRequired => (StatusCode::CONFLICT, "ORDER_PAYMENT_REQUIRED"),
            Self::OrderNoRiderAssigned => (StatusCode::CONFLICT, "ORDER_NO_RIDER_ASSIGNED"),
            Self::OrderNotAssignable => (StatusCode::CONFLICT, "ORDER_NOT_ASSIGNABLE"),
            Self::OfferNotPending => (StatusCode::CONFLICT, "OFFER_NOT_PENDING"),
            Self::RiderAtCapacity => (StatusCode::CONFLICT, "RIDER_AT_CAPACITY"),
            Self::EmailTaken => (StatusCode::CONFLICT, "EMAIL_TAKEN"),
            Self::WebhookEventReplayed => (StatusCode::CONFLICT, "WEBHOOK_EVENT_REPLAYED"),
            Self::SimulationRunning => (StatusCode::CONFLICT, "SIMULATION_RUNNING"),
            Self::PayloadTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "PAYLOAD_TOO_LARGE"),
            Self::ValidationFailed(_) => (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
            Self::IdempotencyKeyReused => {
                (StatusCode::UNPROCESSABLE_ENTITY, "IDEMPOTENCY_KEY_REUSED")
            }
            Self::PaymentAmountMismatch => {
                (StatusCode::UNPROCESSABLE_ENTITY, "PAYMENT_AMOUNT_MISMATCH")
            }
            Self::RateLimited { .. } => (StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED"),
            Self::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR"),
            Self::ServiceUnavailable => (StatusCode::SERVICE_UNAVAILABLE, "SERVICE_UNAVAILABLE"),
            Self::RequestTimeout => (StatusCode::GATEWAY_TIMEOUT, "REQUEST_TIMEOUT"),
        }
    }

    const fn category(&self) -> &'static str {
        match self.status() {
            StatusCode::UNAUTHORIZED => "authentication",
            StatusCode::FORBIDDEN => "authorization",
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => "not_found",
            StatusCode::CONFLICT => "conflict",
            StatusCode::TOO_MANY_REQUESTS => "rate_limit",
            StatusCode::INTERNAL_SERVER_ERROR
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT => "api",
            _ => "invalid_request",
        }
    }

    fn details(&self) -> Option<Value> {
        match self {
            Self::OrderInvalidTransition { from, to } => Some(json!({ "from": from, "to": to })),
            Self::ValidationFailed(fields) => Some(json!({ "fields": fields })),
            _ => None,
        }
    }

    pub fn body(&self) -> ErrorResponse {
        let message = if self.status().is_server_error() {
            "something went wrong".to_owned()
        } else {
            self.to_string()
        };
        ErrorResponse {
            error: ErrorBody {
                kind: self.category(),
                code: self.code(),
                message,
                details: self.details(),
                request_id: REQUEST_ID.try_with(Clone::clone).unwrap_or_default(),
            },
        }
    }
}

impl From<ValidationErrors> for ApiError {
    fn from(errors: ValidationErrors) -> Self {
        let mut fields = FieldErrors::new();
        flatten(&errors, "", &mut fields);
        Self::ValidationFailed(fields)
    }
}

/// Turns nested validator errors into dotted paths: `items[0].qty`, `dropoff.lat`.
fn flatten(errors: &ValidationErrors, prefix: &str, out: &mut FieldErrors) {
    for (name, kind) in errors.errors() {
        let path = match (prefix, name.as_ref()) {
            ("", name) => name.to_owned(),
            (prefix, "__all__") => prefix.to_owned(),
            (prefix, name) => format!("{prefix}.{name}"),
        };
        match kind {
            ValidationErrorsKind::Struct(inner) => flatten(inner, &path, out),
            ValidationErrorsKind::List(items) => {
                for (index, inner) in items {
                    flatten(inner, &format!("{path}[{index}]"), out);
                }
            }
            ValidationErrorsKind::Field(found) => {
                out.entry(path).or_default().extend(found.iter().map(|e| {
                    e.message
                        .as_ref()
                        .map_or_else(|| format!("failed check: {}", e.code), ToString::to_string)
                }));
            }
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorResponse {
    pub error: ErrorBody,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    /// Broad category, for example `conflict`.
    #[serde(rename = "type")]
    #[schema(value_type = String, example = "conflict")]
    pub kind: &'static str,
    /// Stable machine-readable code.
    #[schema(value_type = String, example = "ORDER_INVALID_TRANSITION")]
    pub code: &'static str,
    #[schema(example = "cannot move order from PLACED to DELIVERED")]
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>, example = json!({"from": "PLACED", "to": "DELIVERED"}))]
    pub details: Option<Value>,
    #[schema(example = "0193f1a0-7c1e-7a52-9d0e-3a5a0b6f2c11")]
    pub request_id: String,
}

/// Handler error: a report whose current context is the public error.
#[derive(Debug)]
pub struct AppError(Report<ApiError>);

impl From<Report<ApiError>> for AppError {
    fn from(report: Report<ApiError>) -> Self {
        Self(report)
    }
}

impl From<ApiError> for AppError {
    fn from(error: ApiError) -> Self {
        Self(Report::new(error))
    }
}

/// Lets handlers of `AsyncConnection::transaction` fail with either kind of error.
impl From<diesel::result::Error> for AppError {
    fn from(error: diesel::result::Error) -> Self {
        Self(Report::new(error).change_context(ApiError::Internal))
    }
}

impl AppError {
    pub fn into_report(self) -> Report<ApiError> {
        self.0
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let error = self.0.current_context();
        if error.status().is_server_error() {
            tracing::error!(error = ?self.0, "request failed");
        }
        let mut response = (error.status(), Json(error.body())).into_response();
        if let ApiError::RateLimited { retry_after_secs } = error {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(*retry_after_secs));
        }
        response
    }
}

/// Maps database errors to the public error at the `db` boundary.
pub trait DbResultExt<T> {
    fn db(self) -> AppResult<T>;
}

impl<T> DbResultExt<T> for Result<T, diesel::result::Error> {
    fn db(self) -> AppResult<T> {
        self.change_context(ApiError::Internal)
    }
}
