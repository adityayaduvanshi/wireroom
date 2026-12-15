//! `wireroom-enricher`: consumes raw items from NATS, enriches them, stores them in Postgres and
//! relays them to the `ITEMS` stream through a transactional outbox. Run any number of replicas.

use std::sync::Arc;

use anyhow::Context;
use wireroom_bus::{Bus, ItemSink, NatsReadiness};
use wireroom_config::load_taxonomy;
use wireroom_enrich::Pipeline;
use wireroom_enricher::{EnricherWorker, OutboxRelay, QuoteWriter, SearchIndexer};
use wireroom_search::{MeiliReadiness, MeiliSearch, SearchIndex};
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
    let search = MeiliSearch::new(&config.meilisearch)?;
    search
        .ensure_ready()
        .await
        .context("cannot prepare the search index")?;
    let readiness = ctx
        .readiness()
        .with(PostgresReadiness::new(pool.clone()))
        .with(NatsReadiness::new(bus.client().clone()))
        .with(MeiliReadiness::new(search.client()));
    let ops = ctx
        .spawn_ops_server(config.services.enricher.ops_listen, readiness.clone())
        .await?;

    let taxonomy = Arc::new(load_taxonomy(&config.taxonomy.dir).context("cannot load taxonomy")?);
    let knowledge = wireroom_enrich::Knowledge::load(
        &config.taxonomy.dir,
        &config.enricher.rules_dir,
        &taxonomy,
    )
    .context("cannot load enrichment reference data")?;
    let pipeline = Arc::new(Pipeline::standard(taxonomy, &config.enricher, knowledge));
    tracing::info!(stages = ?pipeline.stage_names(), "pipeline ready");

    let (quote_writer, quote_writing) = QuoteWriter::spawn(
        pool.clone(),
        Some(bus.clone()),
        config.markets.write_interval.get(),
        config.markets.write_batch,
        ctx.shutdown.clone(),
    );
    let worker = Arc::new(
        EnricherWorker::new(pool.clone(), pipeline, config.enricher.clone())
            .with_quote_writer(quote_writer),
    );
    let consume = tokio::spawn(Arc::clone(&worker).run(bus.clone(), ctx.shutdown.clone()));
    let sink: Arc<dyn ItemSink> = Arc::new(bus);
    let relay = OutboxRelay::new(
        pool.clone(),
        sink,
        config.enricher.outbox_batch,
        config.enricher.outbox_interval.get(),
    );
    let relaying = tokio::spawn(relay.run(ctx.shutdown.clone()));
    let index: Arc<dyn SearchIndex> = Arc::new(search);
    let indexer = SearchIndexer::new(
        pool.clone(),
        index,
        config.enricher.outbox_batch,
        config.enricher.outbox_interval.get(),
    );
    let indexing = tokio::spawn(indexer.run(ctx.shutdown.clone()));

    ctx.shutdown.cancelled().await;
    readiness.set_draining();
    consume.await.context("consumer task failed")??;
    relaying.await.context("relay task failed")?;
    quote_writing.await.context("quote writer task failed")?;
    indexing.await.context("indexer task failed")?;
    ops.await.context("ops server task failed")??;
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}
