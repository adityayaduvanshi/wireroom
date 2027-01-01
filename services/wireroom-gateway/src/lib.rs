//! `wireroom-gateway` library: the public HTTP API, used by the binary and by end-to-end tests.

mod api;
mod app;
mod cursor;
mod identity;
mod openapi;
mod problem;
mod ratelimit;
mod realtime;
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
    /// Market calendar (`config/markets.yaml`).
    pub calendar: Arc<wireroom_core::MarketCalendar>,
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
    /// Retention defaults (`retention` config section), for `/v1/system/storage`.
    pub retention_defaults: wireroom_core::RetentionSettings,
    /// Cancelled on shutdown: live connections get a `reconnect` frame and are closed.
    pub shutdown: tokio_util::sync::CancellationToken,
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
    let layers = Arc::new(api::layers::Layers::load(
        &gateway.layers_file,
        &deps.taxonomy,
    )?);
    let hub = realtime::hub::Hub::new(Arc::clone(&deps.taxonomy), gateway.realtime.clone());
    let realtime = Arc::new(realtime::Realtime {
        hub: Arc::clone(&hub),
        pool: deps.pool.clone(),
        taxonomy: Arc::clone(&deps.taxonomy),
        layers: Arc::clone(&layers),
        filter_limits: wireroom_filter::FilterLimits {
            max_values_per_field: gateway.limits.max_values_per_field,
            max_total_values: gateway.limits.max_total_values,
            max_query_chars: gateway.limits.max_query_chars,
        },
        max_query_string_bytes: gateway.limits.max_query_string_bytes,
        shutdown: deps.shutdown.clone(),
    });
    // Live delivery needs the bus; without it (unit tests) the endpoints still accept
    // subscriptions and serve catch-up from Postgres.
    if let Some(bus) = &deps.bus {
        tokio::spawn(Arc::clone(&hub).run(bus.client().clone(), deps.shutdown.clone()));
    }
    tokio::spawn(Arc::clone(&realtime).run_system_channel(deps.readiness.clone()));
    let realtime_routes = axum::Router::new()
        .route("/v1/ws", axum::routing::get(realtime::ws::handler))
        .route("/v1/stream", axum::routing::get(realtime::sse::handler))
        .with_state(realtime);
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
        layers,
        calendar: deps.calendar,
        retention_defaults: deps.retention_defaults,
        taxonomy_etag,
    });
    let api = app::Api {
        state,
        limiter: Arc::new(RateLimiter::new(
            counter,
            gateway.rate_limit.requests_per_minute,
        )),
        trusted: TrustedProxies::parse(&gateway.rate_limit.trusted_proxies),
        extra: realtime_routes,
    };
    Ok(app::router(&gateway, deps.readiness, Some(api)))
}
