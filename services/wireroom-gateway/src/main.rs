//! `wireroom-gateway`: the public API.
//!
//! * `/v1/*` REST API (filter, search, facets, taxonomy, sources, GeoJSON, system status),
//!   rate limited per client IP;
//! * `/openapi.json` and interactive docs at `/docs`;
//! * `/healthz` and `/readyz` publicly, `/metrics` on the internal ops listener.
//!
//! * `/v1/ws` (WebSocket) and `/v1/stream` (SSE) real-time delivery.

use std::sync::Arc;

use anyhow::Context;
use async_trait::async_trait;
use fred::prelude::ClientLike;
use wireroom_bus::{Bus, NatsReadiness};
use wireroom_config::{RateLimitBackend, load_taxonomy};
use wireroom_search::{MeiliReadiness, MeiliSearch, SearchIndex};
use wireroom_storage::{PostgresReadiness, connect_lazy};
use wireroom_telemetry::{ReadinessCheck, ServiceContext, bind, serve};

use wireroom_gateway::{ApiDeps, LimiterBackend, build_router};

const SERVICE: &str = "wireroom-gateway";

struct RedisReadiness(fred::clients::Client);

#[async_trait]
impl ReadinessCheck for RedisReadiness {
    fn name(&self) -> &'static str {
        "redis"
    }

    async fn check(&self) -> Result<(), String> {
        self.0.ping::<()>(None).await.map_err(|e| e.to_string())
    }
}

async fn redis_client(url: &str) -> anyhow::Result<fred::clients::Client> {
    let config = fred::prelude::Config::from_url(url).context("invalid redis url")?;
    let client = fred::types::Builder::from_config(config)
        .build()
        .context("cannot build redis client")?;
    client.init().await.context("cannot connect to redis")?;
    Ok(client)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // `wireroom-gateway openapi` prints the OpenAPI document (dashboard type generation).
    if std::env::args().nth(1).as_deref() == Some("openapi") {
        println!("{}", wireroom_gateway::openapi_json());
        return Ok(());
    }
    let ctx =
        ServiceContext::bootstrap(SERVICE, env!("CARGO_PKG_VERSION")).context("startup failed")?;
    let config = ctx.config.clone();
    let gateway = config.gateway.clone();
    if gateway.cursor_secret.expose().contains("change-me") && config.environment == "production" {
        tracing::warn!(
            "gateway.cursor_secret is the default; set WIREROOM__GATEWAY__CURSOR_SECRET"
        );
    }

    let pool = connect_lazy(&config.database)?;
    let bus = Bus::connect(&config.nats, SERVICE)
        .await
        .context("cannot connect to NATS")?;
    let search = MeiliSearch::new(&config.meilisearch)?;
    search
        .ensure_ready()
        .await
        .context("cannot prepare the search index")?;
    let taxonomy = Arc::new(load_taxonomy(&config.taxonomy.dir).context("cannot load taxonomy")?);
    let calendar = Arc::new(
        wireroom_config::load_markets(&config.markets.calendar_file)
            .context("cannot load the market calendar")?,
    );

    let mut readiness = ctx
        .readiness()
        .with(PostgresReadiness::new(pool.clone()))
        .with(NatsReadiness::new(bus.client().clone()))
        .with(MeiliReadiness::new(search.client()));
    let limiter_backend = match gateway.rate_limit.backend {
        RateLimitBackend::Memory => LimiterBackend::Memory,
        RateLimitBackend::Redis => {
            let redis = redis_client(config.redis.url.expose().as_str()).await?;
            readiness = readiness.with(RedisReadiness(redis.clone()));
            LimiterBackend::Redis(redis)
        }
    };
    let ops = ctx
        .spawn_ops_server(config.services.gateway.ops_listen, readiness.clone())
        .await?;

    let streams = &config.nats.streams;
    let router = build_router(ApiDeps {
        pool: pool.clone(),
        search: Arc::new(search) as Arc<dyn SearchIndex>,
        taxonomy,
        calendar,
        gateway: gateway.clone(),
        bus: Some(bus),
        readiness: readiness.clone(),
        enricher_consumer: config.enricher.consumer.clone(),
        stream_names: vec![
            streams.raw.name.clone(),
            streams.items.name.clone(),
            streams.dlq.name.clone(),
        ],
        limiter: limiter_backend,
        retention_defaults: config.retention.default_settings(),
        shutdown: ctx.shutdown.clone(),
    })
    .map_err(anyhow::Error::msg)?;

    let listener = bind(gateway.listen).await?;
    tracing::info!(addr = %gateway.listen, "public API listening (docs at /docs)");
    let server = tokio::spawn(serve(listener, router, ctx.shutdown.clone()));

    // On SIGINT/SIGTERM: report `draining`, stop accepting, give in-flight requests a grace period.
    ctx.shutdown.cancelled().await;
    readiness.set_draining();
    let grace = gateway.shutdown_grace.get();
    if let Ok(joined) = tokio::time::timeout(grace, server).await {
        joined.context("public server task failed")??;
    } else {
        tracing::warn!(
            grace_ms = grace.as_millis(),
            "in-flight requests did not finish in time"
        );
    }
    ops.await.context("ops server task failed")??;
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}
