//! Common bootstrap for long-running Wireroom services.

use std::net::SocketAddr;

use metrics_exporter_prometheus::PrometheusHandle;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use wireroom_config::{AppConfig, ConfigError, ConfigLoader};

use crate::{
    Readiness, TelemetryError, bind, init_tracing, install_metrics, ops_router, serve, spawn_upkeep,
};

/// Service startup failed.
#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    /// Configuration could not be loaded.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// Logging/metrics could not be initialized.
    #[error(transparent)]
    Telemetry(#[from] TelemetryError),
    /// A listener could not be bound.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A started service: configuration, metrics handle and the process-wide shutdown token.
pub struct ServiceContext {
    /// Service name (e.g. `wireroom-gateway`).
    pub name: &'static str,
    /// Validated configuration.
    pub config: AppConfig,
    /// Prometheus handle for `/metrics`.
    pub metrics: PrometheusHandle,
    /// Cancelled when the process should shut down.
    pub shutdown: CancellationToken,
}

impl ServiceContext {
    /// Loads configuration, installs logging and metrics, and wires SIGINT/SIGTERM to
    /// [`ServiceContext::shutdown`].
    pub fn bootstrap(name: &'static str, version: &'static str) -> Result<Self, BootstrapError> {
        let loader = ConfigLoader::from_env();
        let config = loader.load()?;
        init_tracing(&config.telemetry)?;
        let metrics = install_metrics(name, version)?;
        let shutdown = CancellationToken::new();
        spawn_upkeep(metrics.clone(), shutdown.clone());
        let signal_token = shutdown.clone();
        tokio::spawn(async move {
            crate::shutdown_signal().await;
            signal_token.cancel();
        });
        tracing::info!(
            service = name,
            version,
            environment = %config.environment,
            config_dir = %loader.dir().display(),
            "service starting"
        );
        Ok(Self {
            name,
            config,
            metrics,
            shutdown,
        })
    }

    /// Readiness set using the configured per-check timeout.
    pub fn readiness(&self) -> Readiness {
        Readiness::new(self.config.telemetry.readiness_timeout.get())
    }

    /// Binds and serves `/healthz`, `/readyz` and `/metrics` on `addr` until shutdown.
    pub async fn spawn_ops_server(
        &self,
        addr: SocketAddr,
        readiness: Readiness,
    ) -> Result<JoinHandle<std::io::Result<()>>, BootstrapError> {
        let listener = bind(addr).await?;
        tracing::info!(%addr, "ops endpoints listening (/healthz, /readyz, /metrics)");
        let router = ops_router(readiness, self.metrics.clone());
        Ok(tokio::spawn(serve(listener, router, self.shutdown.clone())))
    }
}
