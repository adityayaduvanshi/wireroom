//! `wireroom-ingest`: polls configured sources and publishes raw items to the NATS `RAW` stream.
//!
//! Replicas coordinate through Postgres leases, so any number can run side by side. Source
//! definitions are hot-reloaded from `config/sources/` when `sources.watch` is on.

use std::sync::{Arc, RwLock};

use anyhow::Context;
use wireroom_bus::{Bus, NatsReadiness, RawSink};
use wireroom_ingest::{
    Scheduler, StreamSupervisor, build_fetch_context, build_limiter, load_and_sync, replica_id,
    spawn_watcher,
};
use wireroom_sources::RedisReadiness;
use wireroom_storage::{PostgresReadiness, connect_lazy};
use wireroom_telemetry::ServiceContext;

const SERVICE: &str = "wireroom-ingest";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ctx =
        ServiceContext::bootstrap(SERVICE, env!("CARGO_PKG_VERSION")).context("startup failed")?;
    let config = ctx.config.clone();
    let pool = connect_lazy(&config.database)?;
    let bus = Bus::connect(&config.nats, SERVICE)
        .await
        .context("cannot connect to NATS")?;
    bus.ensure_streams().await?;
    let (limiter, redis) = build_limiter(&config)
        .await
        .context("cannot set up rate limiter")?;

    let mut readiness = ctx
        .readiness()
        .with(PostgresReadiness::new(pool.clone()))
        .with(NatsReadiness::new(bus.client().clone()));
    if let Some(redis) = &redis {
        readiness = readiness.with(RedisReadiness::new(redis.client()));
    }
    let ops = ctx
        .spawn_ops_server(config.services.ingest.ops_listen, readiness.clone())
        .await?;

    if config.fetch.contact_url.contains(".invalid") {
        tracing::warn!("fetch.contact_url is a placeholder; set it so site owners can reach you");
    }
    let (registry, report) = load_and_sync(&config.sources.dir, &pool, &config.fetch.poll)
        .await
        .with_context(|| format!("cannot load sources from {}", config.sources.dir.display()))?;
    tracing::info!(
        sources = registry.len(),
        added = report.added,
        changed = report.changed,
        removed = report.removed,
        "sources loaded"
    );
    let registry = Arc::new(RwLock::new(registry));

    let watcher = if config.sources.watch {
        Some(spawn_watcher(
            config.sources.dir.clone(),
            pool.clone(),
            config.fetch.poll.clone(),
            Arc::clone(&registry),
            ctx.shutdown.clone(),
        )?)
    } else {
        None
    };

    let fetch = build_fetch_context(&config, limiter)?;
    let sink: Arc<dyn RawSink> = Arc::new(bus);
    let owner = replica_id();
    let streams = Arc::new(StreamSupervisor::new(
        pool.clone(),
        Arc::clone(&registry),
        Arc::clone(&fetch),
        Arc::clone(&sink),
        owner.clone(),
    ));
    let streaming = tokio::spawn(streams.run(ctx.shutdown.clone()));
    let scheduler = Arc::new(Scheduler::new(
        pool.clone(),
        registry,
        fetch,
        sink,
        config.ingest.clone(),
        owner,
    ));
    let run = tokio::spawn(Arc::clone(&scheduler).run(ctx.shutdown.clone()));

    ctx.shutdown.cancelled().await;
    readiness.set_draining();
    run.await.context("scheduler task failed")?;
    streaming.await.context("stream supervisor task failed")?;
    if let Some(w) = watcher {
        w.await.context("watcher task failed")?;
    }
    ops.await.context("ops server task failed")??;
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}
