use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use validator::{Validate, ValidationError};

use super::extract::ValidatedJson;
use crate::{
    auth::AuthUser,
    core::accounts::{self, Registration},
    db::accounts::Account,
    errors::{ApiError, AppError, ErrorResponse},
    state::AppState,
    types::{LatLng, Role},
};

#[derive(Deserialize, Validate, ToSchema)]
#[schema(example = json!({
    "email": "asha@example.com", "password": "correct-horse", "name": "Asha", "role": "customer",
    "location": {"lat": 12.9716, "lng": 77.5946}
}))]
pub struct RegisterRequest {
    #[validate(email(message = "must be an email address"))]
    email: String,
    #[validate(length(min = 8, max = 128, message = "must be 8 to 128 characters"))]
    password: String,
    #[validate(length(min = 1, max = 100, message = "must be 1 to 100 characters"))]
    name: String,
    /// `customer`, `restaurant` or `rider`.
    #[validate(custom(function = "self_service_role"))]
    role: Role,
    /// Required for a restaurant (pickup point). For a customer, a saved address.
    #[validate(nested)]
    location: Option<LatLng>,
    /// Orders carried at once. Required for a rider, ignored for anyone else.
    #[validate(range(min = 1, max = 10, message = "must be between 1 and 10"))]
    capacity: Option<i32>,
}

fn self_service_role(role: &Role) -> Result<(), ValidationError> {
    if *role == Role::Admin {
        return Err(ValidationError::new("role")
            .with_message("must be customer, restaurant or rider".into()));
    }
    Ok(())
}

#[derive(Deserialize, Validate, ToSchema)]
#[schema(example = json!({"email": "asha@example.com", "password": "correct-horse"}))]
pub struct LoginRequest {
    email: String,
    #[validate(length(max = 128, message = "must be at most 128 characters"))]
    password: String,
}

#[derive(Serialize, ToSchema)]
pub struct UserView {
    /// Prefixed with the role.
    #[schema(example = "customer_0193f1a07c1e7a529d0e3a5a0b6f2c12")]
    id: String,
    role: Role,
    name: String,
    /// `null` for test actors.
    email: Option<String>,
}

impl From<Account> for UserView {
    fn from(user: Account) -> Self {
        Self {
            id: user.id.text(user.role),
            role: user.role,
            name: user.name,
            email: user.email,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct Session {
    user: UserView,
    /// Send as `Authorization: Bearer <token>`.
    token: String,
}

fn session(state: &AppState, user: Account) -> Result<Session, AppError> {
    Ok(Session {
        token: state.jwt.issue(user.id, user.role)?,
        user: user.into(),
    })
}

/// Create an account.
#[utoipa::path(post, path = "/api/auth/register", tag = "auth", request_body = RegisterRequest, responses(
    (status = 201, description = "Account created", body = Session),
    (status = 400, description = "`VALIDATION_FAILED` or `INVALID_JSON`", body = ErrorResponse),
    (status = 409, description = "`EMAIL_TAKEN`", body = ErrorResponse),
))]
pub async fn register(
    State(state): State<AppState>,
    ValidatedJson(request): ValidatedJson<RegisterRequest>,
) -> Result<(StatusCode, Json<Session>), AppError> {
    if request.role == Role::Restaurant && request.location.is_none() {
        return Err(ApiError::field("location", "is required for a restaurant").into());
    }
    if request.role == Role::Rider && request.capacity.is_none() {
        return Err(ApiError::field("capacity", "is required for a rider").into());
    }
    let user = accounts::register(
        &state,
        Registration {
            email: request.email,
            password: request.password,
            name: request.name,
            role: request.role,
            location: request.location,
            capacity: request.capacity,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(session(&state, user)?)))
}

/// Exchange credentials for a token.
#[utoipa::path(post, path = "/api/auth/login", tag = "auth", request_body = LoginRequest, responses(
    (status = 200, description = "Signed in", body = Session),
    (status = 401, description = "`INVALID_CREDENTIALS`", body = ErrorResponse),
))]
pub async fn login(
    State(state): State<AppState>,
    ValidatedJson(request): ValidatedJson<LoginRequest>,
) -> Result<Json<Session>, AppError> {
    let user = accounts::login(&state, &request.email, request.password).await?;
    Ok(Json(session(&state, user)?))
}

#[derive(Serialize, ToSchema)]
pub struct Me {
    user: UserView,
}

/// The caller's own account.
#[utoipa::path(get, path = "/api/auth/me", tag = "auth", security(("bearer" = [])), responses(
    (status = 200, description = "The account", body = Me),
    (status = 401, description = "`UNAUTHENTICATED`, `INVALID_TOKEN` or `TOKEN_EXPIRED`", body = ErrorResponse),
))]
pub async fn me(State(state): State<AppState>, caller: AuthUser) -> Result<Json<Me>, AppError> {
    let user = crate::db::accounts::by_id(&mut *state.db.conn().await?, caller.id)
        .await?
        .ok_or(ApiError::InvalidToken)?;
    Ok(Json(Me { user: user.into() }))
}
