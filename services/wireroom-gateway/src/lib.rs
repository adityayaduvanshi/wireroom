//! `wireroom-gateway` library: the public HTTP API, used by the binary and by end-to-end tests.

mod api;
mod app;
mod cursor;
mod identity;
mod openapi;
mod problem;
mod ratelimit;
mod state;

use std::sync::Arc;

use sha2::{Digest, Sha256};
use sqlx::PgPool;
use wireroom_bus::Bus;
use wireroom_config::GatewayConfig;
use wireroom_core::Taxonomy;
use wireroom_search::SearchIndex;
use wireroom_telemetry::Readiness;

use crate::cursor::CursorCodec;
use crate::identity::TrustedProxies;
use crate::ratelimit::{MemoryCounter, RateLimiter, RedisCounter, WindowCounter};
use crate::state::AppState;

/// Where rate-limit counters live.
pub enum LimiterBackend {
    /// Process-local.
    Memory,
    /// Redis (shared across replicas).
    Redis(fred::clients::Client),
}

/// Everything the public router needs.
pub struct ApiDeps {
    /// Database pool.
    pub pool: PgPool,
    /// Search index.
    pub search: Arc<dyn SearchIndex>,
    /// Taxonomy.
    pub taxonomy: Arc<Taxonomy>,
    /// Gateway configuration.
    pub gateway: GatewayConfig,
    /// Bus connection (for status reporting).
    pub bus: Option<Bus>,
    /// Readiness checks (also used by `/v1/system/status`).
    pub readiness: Readiness,
    /// Durable consumer name of the enricher (consumer-lag reporting).
    pub enricher_consumer: String,
    /// Stream names RAW, ITEMS, DLQ.
    pub stream_names: Vec<String>,
    /// Rate-limit counter backend.
    pub limiter: LimiterBackend,
}

/// The OpenAPI document as JSON (for type generation and drift checks).
pub fn openapi_json() -> String {
    use utoipa::OpenApi as _;
    openapi::ApiDoc::openapi()
        .to_pretty_json()
        .unwrap_or_default()
}

/// Builds the public router (health, `/v1`, `/openapi.json`, `/docs`).
pub fn build_router(deps: ApiDeps) -> Result<axum::Router, String> {
    let taxonomy_etag = format!(
        "\"{}\"",
        hex::encode(
            &Sha256::digest(serde_json::to_vec(deps.taxonomy.data()).unwrap_or_default())[..12]
        )
    );
    let counter: Arc<dyn WindowCounter> = match deps.limiter {
        LimiterBackend::Memory => Arc::new(MemoryCounter::default()),
        LimiterBackend::Redis(client) => Arc::new(RedisCounter::new(client)),
    };
    let gateway = deps.gateway;
    let state = Arc::new(AppState {
        pool: deps.pool,
        search: deps.search,
        taxonomy: deps.taxonomy,
        limits: gateway.limits.clone(),
        cursors: CursorCodec::new(gateway.cursor_secret.expose())?,
        bus: deps.bus,
        readiness: deps.readiness.clone(),
        enricher_consumer: deps.enricher_consumer,
        stream_names: deps.stream_names,
        taxonomy_etag,
    });
    let api = app::Api {
        state,
        limiter: Arc::new(RateLimiter::new(
            counter,
            gateway.rate_limit.requests_per_minute,
        )),
        trusted: TrustedProxies::parse(&gateway.rate_limit.trusted_proxies),
    };
    Ok(app::router(&gateway, deps.readiness, Some(api)))
}
