//! `wireroom-intel-worker`: Scheduled intelligence jobs: briefs, trending, Signal Index, retention.
//!
//! Milestone M0: the service starts, logs JSON, serves `/healthz`, `/readyz` and `/metrics`
//! on its ops listener and shuts down gracefully. Its workload lands in later milestones.

use anyhow::Context;
use wireroom_storage::{PostgresReadiness, connect_lazy};
use wireroom_telemetry::ServiceContext;

const SERVICE: &str = "wireroom-intel-worker";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ctx =
        ServiceContext::bootstrap(SERVICE, env!("CARGO_PKG_VERSION")).context("startup failed")?;
    let pool = connect_lazy(&ctx.config.database)?;
    let readiness = ctx.readiness().with(PostgresReadiness::new(pool.clone()));
    let ops = ctx
        .spawn_ops_server(
            ctx.config.services.intel_worker.ops_listen,
            readiness.clone(),
        )
        .await?;

    tracing::info!(
        "idle: briefs, trending and Signal Index jobs arrive in milestones M4 and M5b; no jobs are scheduled yet"
    );

    ctx.shutdown.cancelled().await;
    readiness.set_draining();
    ops.await.context("ops server task failed")??;
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}
