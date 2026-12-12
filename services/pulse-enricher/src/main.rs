//! `pulse-enricher`: Consumes raw items, enriches, stores, indexes and publishes them.
//!
//! Milestone M0: the service starts, logs JSON, serves `/healthz`, `/readyz` and `/metrics`
//! on its ops listener and shuts down gracefully. Its workload lands in later milestones.

use anyhow::Context;
use pulse_storage::{PostgresReadiness, connect_lazy};
use pulse_telemetry::ServiceContext;

const SERVICE: &str = "pulse-enricher";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ctx =
        ServiceContext::bootstrap(SERVICE, env!("CARGO_PKG_VERSION")).context("startup failed")?;
    let pool = connect_lazy(&ctx.config.database)?;
    // The enricher owns the schema; in development it applies pending migrations on startup.
    if ctx.config.database.run_migrations {
        pulse_storage::migrate(&pool)
            .await
            .context("cannot apply database migrations")?;
    }
    let readiness = ctx.readiness().with(PostgresReadiness::new(pool.clone()));
    let ops = ctx
        .spawn_ops_server(ctx.config.services.enricher.ops_listen, readiness.clone())
        .await?;

    tracing::info!(
        "idle: the enrichment pipeline arrives in milestone M1; no bus consumer is running yet"
    );

    ctx.shutdown.cancelled().await;
    readiness.set_draining();
    ops.await.context("ops server task failed")??;
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}
