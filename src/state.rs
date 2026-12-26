use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::{
    auth::JwtKeys,
    core::{
        routing::RoadEngine,
        simulation::Simulations,
        support::llm::{Claude, LlmClient},
    },
    db::Db,
    errors::AppResult,
    redis::{Hub, RedisHandle},
    settings::Settings,
};

#[derive(Clone)]
pub struct AppState {
    pub settings: Arc<Settings>,
    pub db: Db,
    pub redis: RedisHandle,
    pub hub: Hub,
    pub jwt: JwtKeys,
    /// `None` when no model is configured; support then answers from templates.
    pub llm: Option<Arc<dyn LlmClient>>,
    /// `None` when no Mapbox token is configured; arrival times then use straight lines.
    pub road_engine: Option<Arc<RoadEngine>>,
    pub simulations: Arc<Simulations>,
    /// Cancelled once, at shutdown. Ends SSE streams and worker loops.
    pub cancel: CancellationToken,
}

impl AppState {
    pub async fn new(settings: Settings, db: Db) -> AppResult<Self> {
        Ok(Self {
            redis: RedisHandle::connect(&settings.redis).await?,
            jwt: JwtKeys::new(&settings.auth)?,
            hub: Hub::default(),
            llm: Claude::from_settings(&settings.llm)?
                .map(|client| Arc::new(client) as Arc<dyn LlmClient>),
            road_engine: RoadEngine::from_settings(&settings.routing)?.map(Arc::new),
            simulations: Arc::default(),
            cancel: CancellationToken::new(),
            db,
            settings: Arc::new(settings),
        })
    }
}
