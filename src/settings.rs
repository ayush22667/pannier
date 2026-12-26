//! Layered configuration: embedded defaults, then `$PANNIER_CONFIG`, then `PANNIER__*`.

use std::time::Duration;

use axum::http::HeaderName;
use config::{Config, Environment, File, FileFormat};
use error_stack::{Report, ResultExt};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

const DEFAULTS: &str = include_str!("../config/default.toml");
const MIN_JWT_SECRET_BYTES: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("could not load configuration")]
    Load,
    #[error("invalid configuration: {0}")]
    Invalid(&'static str),
}

#[derive(Debug, Clone, Deserialize)]
pub struct Settings {
    pub server: Server,
    pub database: Database,
    pub redis: Redis,
    pub auth: Auth,
    pub eval: Eval,
    pub payments: Payments,
    pub orders: Orders,
    pub dispatch: Dispatch,
    pub location: Location,
    pub eta: Eta,
    pub routing: Routing,
    pub delay: Delay,
    pub batching: Batching,
    pub surge: Surge,
    pub rate_limit: RateLimit,
    pub llm: Llm,
    pub log: Log,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcessRole {
    All,
    Api,
    Worker,
}

impl ProcessRole {
    pub const fn serves_api(self) -> bool {
        matches!(self, Self::All | Self::Api)
    }

    pub const fn runs_workers(self) -> bool {
        matches!(self, Self::All | Self::Worker)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub role: ProcessRole,
    pub shutdown_timeout_secs: u64,
    pub request_timeout_secs: u64,
    pub body_limit_bytes: usize,
    pub client_ip_header: String,
    /// Directory holding the built web app. Empty: the service is API only.
    pub static_dir: String,
}

impl Server {
    fn validate(&self) -> Result<(), SettingsError> {
        reject_if(
            !self.client_ip_header.is_empty()
                && HeaderName::from_bytes(self.client_ip_header.as_bytes()).is_err(),
            "server.client_ip_header is not a header name",
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Database {
    pub url: SecretString,
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout_secs: u64,
}

impl Database {
    fn validate(&self) -> Result<(), SettingsError> {
        reject_if(is_blank(&self.url), "database.url is required")
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Redis {
    pub url: SecretString,
    pub pool_size: usize,
    pub key_prefix: String,
}

impl Redis {
    fn validate(&self) -> Result<(), SettingsError> {
        reject_if(is_blank(&self.url), "redis.url is required")
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Auth {
    pub jwt_secret: SecretString,
    pub issuer: String,
    pub token_ttl_secs: u64,
    pub admin_email: String,
    pub admin_password: SecretString,
}

impl Auth {
    fn validate(&self) -> Result<(), SettingsError> {
        reject_if(
            self.jwt_secret.expose_secret().len() < MIN_JWT_SECRET_BYTES,
            "auth.jwt_secret must be at least 32 bytes",
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Eval {
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Payments {
    pub webhook_secret: SecretString,
    pub reject_replays: bool,
    pub auto_accept: bool,
}

impl Payments {
    fn validate(&self) -> Result<(), SettingsError> {
        reject_if(
            is_blank(&self.webhook_secret),
            "payments.webhook_secret is required",
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Orders {
    pub currency: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Dispatch {
    pub offer_ttl_secs: u32,
    pub offer_markers: bool,
    pub radius_m: f64,
    pub candidates: u32,
    pub retry_delay_ms: u64,
    pub slow_retry_after_secs: u64,
    pub slow_retry_delay_ms: u64,
    pub contended_retry_ms: u64,
    pub lease_secs: u32,
    pub relay_poll_ms: u64,
    pub relay_batch: u32,
    pub consumer_concurrency: usize,
    pub reclaim_idle_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Location {
    pub offline_after_secs: u32,
    pub sweep_interval_ms: u64,
}

impl Location {
    pub const fn offline_after(&self) -> Duration {
        Duration::from_secs(self.offline_after_secs as u64)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Eta {
    pub speed_kmph: f64,
    pub road_factor: f64,
    pub prep_secs: u32,
    pub pickup_dwell_secs: u32,
    pub dropoff_dwell_secs: u32,
    pub assign_buffer_secs: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Routing {
    pub mapbox_token: SecretString,
    pub base_url: String,
    pub profile: String,
    pub timeout_ms: u64,
    pub cache_ttl_secs: u32,
    pub retry_after_secs: u64,
}

impl Routing {
    fn validate(&self) -> Result<(), SettingsError> {
        let is_http = reqwest::Url::parse(&self.base_url)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https"));
        reject_if(!is_http, "routing.base_url is not an http(s) URL")
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Delay {
    pub payment_sla_secs: u32,
    pub accept_sla_secs: u32,
    pub prep_grace: f64,
    pub assign_sla_secs: u32,
    pub pickup_sla_secs: u32,
    pub transit_grace: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Batching {
    pub enabled: bool,
    pub max_pickup_gap_m: f64,
    pub max_dropoff_gap_m: f64,
    pub compatible_factor: f64,
    pub busy_penalty_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Surge {
    pub enabled: bool,
    pub cell_deg: f64,
    pub max_multiplier: f64,
    pub cache_ttl_secs: u32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Bucket {
    pub burst: u32,
    pub per_sec: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RateLimit {
    pub enabled: bool,
    pub auth: Bucket,
    pub support: Bucket,
    pub location: Bucket,
    pub default: Bucket,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Llm {
    pub base_url: String,
    pub api_key: SecretString,
    pub model: String,
    pub timeout_secs: u64,
}

impl Llm {
    pub fn is_enabled(&self) -> bool {
        !is_blank(&self.api_key) && !self.model.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    Pretty,
    Json,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Log {
    pub format: LogFormat,
}

impl Settings {
    /// Loads and validates the process configuration.
    pub fn load() -> Result<Self, Report<SettingsError>> {
        let mut builder = Config::builder().add_source(File::from_str(DEFAULTS, FileFormat::Toml));
        if let Ok(path) = std::env::var("PANNIER_CONFIG") {
            builder = builder.add_source(File::with_name(&path).required(true));
        }
        // No `try_parsing`: it would rewrite a secret such as "00123" to 123. Strings are
        // converted to the field's type on deserialization instead.
        let mut settings: Self = builder
            .add_source(Environment::with_prefix("PANNIER").separator("__"))
            .build()
            .and_then(Config::try_deserialize)
            .change_context(SettingsError::Load)?;

        settings.apply_platform_fallbacks()?;
        settings.validate()?;
        Ok(settings)
    }

    /// Embedded defaults only; the starting point for tests.
    pub fn defaults() -> Result<Self, Report<SettingsError>> {
        Config::builder()
            .add_source(File::from_str(DEFAULTS, FileFormat::Toml))
            .build()
            .and_then(Config::try_deserialize)
            .change_context(SettingsError::Load)
    }

    /// Hosting platforms inject `PORT`, `DATABASE_URL` and `REDIS_URL`.
    fn apply_platform_fallbacks(&mut self) -> Result<(), Report<SettingsError>> {
        if std::env::var_os("PANNIER__SERVER__PORT").is_none()
            && let Ok(port) = std::env::var("PORT")
        {
            self.server.port = port
                .parse()
                .change_context(SettingsError::Invalid("PORT is not a port number"))?;
        }
        // Railway's edge replaces any X-Real-IP a caller sends. Its X-Forwarded-For may carry
        // extra internal hops, so that one is not used.
        if self.server.client_ip_header.is_empty()
            && std::env::var_os("RAILWAY_ENVIRONMENT_ID").is_some()
        {
            "x-real-ip".clone_into(&mut self.server.client_ip_header);
        }
        for (field, name) in [
            (&mut self.database.url, "DATABASE_URL"),
            (&mut self.redis.url, "REDIS_URL"),
        ] {
            if is_blank(field)
                && let Ok(value) = std::env::var(name)
            {
                *field = value.into();
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), SettingsError> {
        self.server.validate()?;
        self.database.validate()?;
        self.redis.validate()?;
        self.auth.validate()?;
        self.payments.validate()?;
        self.routing.validate()
    }

    pub const fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.server.request_timeout_secs)
    }
}

fn reject_if(invalid: bool, problem: &'static str) -> Result<(), SettingsError> {
    if invalid {
        Err(SettingsError::Invalid(problem))
    } else {
        Ok(())
    }
}

pub fn is_blank(secret: &SecretString) -> bool {
    secret.expose_secret().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_is_refused_until_required_secrets_are_set() {
        let mut settings = Settings::defaults().unwrap();
        settings.database.url = "postgres://x".into();
        settings.redis.url = "redis://x".into();
        settings.payments.webhook_secret = "whsec".into();
        settings.auth.jwt_secret = "short".into();
        assert!(settings.validate().is_err());
        settings.auth.jwt_secret = "0123456789abcdef0123456789abcdef".into();
        assert!(settings.validate().is_ok());
        settings.payments.webhook_secret = "".into();
        assert!(settings.validate().is_err());
    }

    #[test]
    fn debug_output_redacts_secrets() {
        let mut settings = Settings::defaults().unwrap();
        settings.auth.jwt_secret = "do-not-print-me".into();
        assert!(!format!("{settings:?}").contains("do-not-print-me"));
    }
}
