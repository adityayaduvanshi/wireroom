//! Prometheus metrics recorder.

use std::time::Duration;

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use tokio_util::sync::CancellationToken;

use crate::TelemetryError;

/// Installs the global Prometheus recorder with a `service` label on every series and records
/// `wireroom_build_info`.
pub fn install_metrics(
    service: &'static str,
    version: &'static str,
) -> Result<PrometheusHandle, TelemetryError> {
    let handle = PrometheusBuilder::new()
        .add_global_label("service", service)
        .install_recorder()
        .map_err(|e| TelemetryError::Metrics(e.to_string()))?;
    metrics::describe_gauge!(
        "wireroom_build_info",
        "Build information; value is always 1."
    );
    metrics::gauge!("wireroom_build_info", "version" => version).set(1.0);
    metrics::describe_gauge!(
        "wireroom_readiness_check_ok",
        "1 if the named readiness check passed on its last evaluation, else 0."
    );
    Ok(handle)
}

/// Periodically drains histogram buckets so the exporter's memory stays bounded.
pub fn spawn_upkeep(
    handle: PrometheusHandle,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                _ = interval.tick() => handle.run_upkeep(),
            }
        }
    })
}
