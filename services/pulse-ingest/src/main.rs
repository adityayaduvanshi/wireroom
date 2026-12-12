//! `pulse-ingest`: Source scheduler and fetchers; publishes raw items to the bus.
//!
//! Milestone M0: the service starts, logs JSON, serves `/healthz`, `/readyz` and `/metrics`
//! on its ops listener and shuts down gracefully. Its workload lands in later milestones.

use anyhow::Context;
use pulse_storage::{PostgresReadiness, connect_lazy};
use pulse_telemetry::ServiceContext;

const SERVICE: &str = "pulse-ingest";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ctx =
        ServiceContext::bootstrap(SERVICE, env!("CARGO_PKG_VERSION")).context("startup failed")?;
    let pool = connect_lazy(&ctx.config.database)?;
    let readiness = ctx.readiness().with(PostgresReadiness::new(pool.clone()));
    let ops = ctx
        .spawn_ops_server(ctx.config.services.ingest.ops_listen, readiness.clone())
        .await?;

    tracing::info!(
        "idle: RSS ingestion (scheduler, fetchers, bus publishing) arrives in milestone M1; no sources are scheduled yet"
    );

    ctx.shutdown.cancelled().await;
    readiness.set_draining();
    ops.await.context("ops server task failed")??;
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}
