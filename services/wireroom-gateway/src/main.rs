//! `wireroom-gateway`: the public API (REST, WebSocket, SSE).
//!
//! Milestone M0: serves `/healthz` and `/readyz` publicly (with the full middleware stack:
//! request ids, tracing, timeouts, body limits, compression, CORS, panic catching) and
//! `/metrics` on the internal ops listener. The `/v1` API arrives in milestone M2.

mod app;
mod problem;

use anyhow::Context;
use wireroom_storage::{PostgresReadiness, connect_lazy};
use wireroom_telemetry::{ServiceContext, bind, serve};

const SERVICE: &str = "wireroom-gateway";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ctx =
        ServiceContext::bootstrap(SERVICE, env!("CARGO_PKG_VERSION")).context("startup failed")?;
    let pool = connect_lazy(&ctx.config.database)?;
    let readiness = ctx.readiness().with(PostgresReadiness::new(pool.clone()));
    let ops = ctx
        .spawn_ops_server(ctx.config.services.gateway.ops_listen, readiness.clone())
        .await?;

    let gateway = &ctx.config.gateway;
    let listener = bind(gateway.listen).await?;
    tracing::info!(addr = %gateway.listen, "public API listening");
    let server = tokio::spawn(serve(
        listener,
        app::router(gateway, readiness.clone()),
        ctx.shutdown.clone(),
    ));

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
