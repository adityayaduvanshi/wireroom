//! `wireroom-enricher`: consumes raw items from NATS, enriches them, stores them in Postgres and
//! relays them to the `ITEMS` stream through a transactional outbox. Run any number of replicas.

use std::sync::Arc;

use anyhow::Context;
use wireroom_bus::{Bus, ItemSink, NatsReadiness};
use wireroom_config::load_taxonomy;
use wireroom_enrich::Pipeline;
use wireroom_enricher::{EnricherWorker, OutboxRelay};
use wireroom_storage::{PostgresReadiness, connect_lazy};
use wireroom_telemetry::ServiceContext;

const SERVICE: &str = "wireroom-enricher";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ctx =
        ServiceContext::bootstrap(SERVICE, env!("CARGO_PKG_VERSION")).context("startup failed")?;
    let config = ctx.config.clone();
    let pool = connect_lazy(&config.database)?;
    // The enricher owns the schema; in development it applies pending migrations on startup.
    if config.database.run_migrations {
        wireroom_storage::migrate(&pool)
            .await
            .context("cannot apply database migrations")?;
    }
    let bus = Bus::connect(&config.nats, SERVICE)
        .await
        .context("cannot connect to NATS")?;
    bus.ensure_streams().await?;
    let readiness = ctx
        .readiness()
        .with(PostgresReadiness::new(pool.clone()))
        .with(NatsReadiness::new(bus.client().clone()));
    let ops = ctx
        .spawn_ops_server(config.services.enricher.ops_listen, readiness.clone())
        .await?;

    let taxonomy = Arc::new(load_taxonomy(&config.taxonomy.dir).context("cannot load taxonomy")?);
    let pipeline = Arc::new(Pipeline::standard(taxonomy, &config.enricher));
    tracing::info!(stages = ?pipeline.stage_names(), "pipeline ready");

    let worker = Arc::new(EnricherWorker::new(
        pool.clone(),
        pipeline,
        config.enricher.clone(),
    ));
    let consume = tokio::spawn(Arc::clone(&worker).run(bus.clone(), ctx.shutdown.clone()));
    let sink: Arc<dyn ItemSink> = Arc::new(bus);
    let relay = OutboxRelay::new(
        pool.clone(),
        sink,
        config.enricher.outbox_batch,
        config.enricher.outbox_interval.get(),
    );
    let relaying = tokio::spawn(relay.run(ctx.shutdown.clone()));

    ctx.shutdown.cancelled().await;
    readiness.set_draining();
    consume.await.context("consumer task failed")??;
    relaying.await.context("relay task failed")?;
    ops.await.context("ops server task failed")??;
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}
