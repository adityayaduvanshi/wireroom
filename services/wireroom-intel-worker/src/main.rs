//! `wireroom-intel-worker`: scheduled intelligence jobs and the internal admin API.
//!
//! * the data-retention job (every `retention.interval`, ADR-0017);
//! * the admin API on `admin.listen` (loopback only) for the dashboard's `/admin` page;
//! * `/healthz`, `/readyz` and `/metrics` on its ops listener.
//!
//! Briefs, trending and the Signal Index arrive in milestone M5b.

use std::sync::Arc;

use anyhow::Context;
use wireroom_intel_worker::admin;
use wireroom_intel_worker::retention::RetentionJob;
use wireroom_search::{MeiliReadiness, MeiliSearch, SearchIndex};
use wireroom_storage::{PostgresReadiness, connect_lazy};
use wireroom_telemetry::{ServiceContext, bind, serve};

const SERVICE: &str = "wireroom-intel-worker";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ctx =
        ServiceContext::bootstrap(SERVICE, env!("CARGO_PKG_VERSION")).context("startup failed")?;
    let config = ctx.config.clone();
    let pool = connect_lazy(&config.database)?;
    let search = MeiliSearch::new(&config.meilisearch)?;
    let readiness = ctx
        .readiness()
        .with(PostgresReadiness::new(pool.clone()))
        .with(MeiliReadiness::new(search.client()));
    let ops = ctx
        .spawn_ops_server(config.services.intel_worker.ops_listen, readiness.clone())
        .await?;

    let retention = &config.retention;
    let job = Arc::new(RetentionJob::new(
        pool.clone(),
        Arc::new(search) as Arc<dyn SearchIndex>,
        retention.default_settings(),
        retention.batch_size,
        retention.max_rows_per_run,
    ));
    let periodic = tokio::spawn(
        Arc::clone(&job).run_periodically(retention.interval.get(), ctx.shutdown.clone()),
    );
    tracing::info!(interval = %retention.interval, "retention job scheduled");

    if !config.admin.listen.ip().is_loopback() {
        tracing::warn!(
            addr = %config.admin.listen,
            "admin API is not on a loopback address: publish its port only to the host's loopback"
        );
    }
    let listener = bind(config.admin.listen).await?;
    tracing::info!(addr = %config.admin.listen, "admin API listening (dashboard page: /admin)");
    let admin_server = tokio::spawn(serve(
        listener,
        admin::router(Arc::clone(&job), &config.admin),
        ctx.shutdown.clone(),
    ));

    ctx.shutdown.cancelled().await;
    readiness.set_draining();
    admin_server.await.context("admin server task failed")??;
    periodic.await.context("retention task failed")?;
    ops.await.context("ops server task failed")??;
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}
