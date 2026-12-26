//! HTTP surface: extract, authorize, call `core`, shape the response.

mod admin;
mod auth;
mod eval;
mod extract;
mod health;
mod middleware;
mod openapi;
mod orders;
mod payments;
mod rate_limit;
mod restaurants;
mod riders;
mod support;
mod tracking;
mod web;

use std::path::PathBuf;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request},
    http::{HeaderName, header},
    middleware::{from_fn, from_fn_with_state},
    routing::get,
};
use tower::ServiceBuilder;
use tower_http::{
    catch_panic::CatchPanicLayer,
    cors::{Any, CorsLayer},
};
use utoipa::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};
use utoipa_swagger_ui::SwaggerUi;

use crate::{
    errors::{ApiError, AppError, AppResult},
    settings::ProcessRole,
    state::AppState,
};

/// Builds the router for a role. A worker only answers health checks.
pub fn build(state: &AppState, role: ProcessRole) -> AppResult<Router> {
    let mut timed = OpenApiRouter::with_openapi(openapi::ApiDoc::openapi())
        .routes(routes!(health::live))
        .routes(routes!(health::ready));
    if role.serves_api() {
        timed = timed
            .routes(routes!(auth::register))
            .routes(routes!(auth::login))
            .routes(routes!(auth::me))
            .routes(routes!(orders::create, orders::list))
            .routes(routes!(orders::get))
            .routes(routes!(orders::route))
            .routes(routes!(restaurants::list))
            .routes(routes!(orders::change_status))
            .routes(routes!(riders::get))
            .routes(routes!(riders::report_location))
            .routes(routes!(riders::offers))
            .routes(routes!(riders::accept_offer))
            .routes(routes!(payments::webhook))
            .routes(routes!(support::ask))
            .routes(routes!(admin::delays))
            .routes(routes!(admin::surge));
        if state.settings.eval.enabled {
            timed = timed
                .routes(routes!(eval::create_actors))
                .routes(routes!(admin::simulation, admin::start_simulation));
        }
    }
    let mut all = timed.route_layer(from_fn_with_state(state.clone(), middleware::timeout));
    if role.serves_api() {
        // Merged after the timeout layer: a tracking stream stays open for as long as it takes.
        all = all.merge(OpenApiRouter::new().routes(routes!(tracking::track)));
    }
    let (mut router, api) = all.split_for_parts();

    if role.serves_api() {
        let spec = Json(api.clone());
        router = router
            .route(
                "/openapi.json",
                get(move || std::future::ready(spec.clone())),
            )
            .merge(SwaggerUi::new("/docs").url("/docs/openapi.json", api));
    }

    let layers = ServiceBuilder::new()
        .layer(from_fn(middleware::observe))
        .layer(CatchPanicLayer::custom(middleware::on_panic))
        .layer(cors())
        .layer(DefaultBodyLimit::max(
            state.settings.server.body_limit_bytes,
        ))
        .layer(from_fn_with_state(state.clone(), rate_limit::enforce));
    // Only a process that serves the API also serves the app that calls it.
    let static_dir = Some(state.settings.server.static_dir.as_str())
        .filter(|dir| !dir.is_empty() && role.serves_api())
        .map(PathBuf::from);
    Ok(router
        .fallback(move |request: Request| {
            let static_dir = static_dir.clone();
            async move { web::fallback(static_dir.as_deref(), request).await }
        })
        .method_not_allowed_fallback(async || AppError::from(ApiError::MethodNotAllowed))
        .layer(layers)
        .with_state(state.clone()))
}

fn cors() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            HeaderName::from_static("idempotency-key"),
        ])
        .expose_headers([
            header::RETRY_AFTER,
            HeaderName::from_static("x-request-id"),
            HeaderName::from_static("idempotent-replayed"),
            HeaderName::from_static("x-ratelimit-limit"),
            HeaderName::from_static("x-ratelimit-remaining"),
        ])
}
