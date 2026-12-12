//! Observability and operational plumbing shared by every Wireroom binary.
//!
//! * [`init_tracing`]: JSON (or pretty) structured logs with env-filter directives.
//! * [`install_metrics`]: global Prometheus recorder.
//! * [`ops_router`] / [`health_router`]: `/healthz`, `/readyz`, `/metrics`.
//! * [`Readiness`]: dependency checks plus a draining flag used during graceful shutdown.
//! * [`shutdown_signal`]: resolves on Ctrl-C or SIGTERM.
//! * [`ServiceContext`]: the shared bootstrap every long-running binary uses.

mod logging;
mod metrics_setup;
mod ops;
mod readiness;
mod service;
mod shutdown;

pub use logging::{env_filter, init_tracing};
pub use metrics_setup::{install_metrics, spawn_upkeep};
pub use ops::{bind, health_router, ops_router, serve};
pub use readiness::{CheckResult, Readiness, ReadinessCheck, ReadinessReport};
pub use service::{BootstrapError, ServiceContext};
pub use shutdown::shutdown_signal;

/// Telemetry setup failed.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// Invalid log filter directives.
    #[error("invalid log filter `{directives}`: {reason}")]
    Filter {
        /// The directives that failed to parse.
        directives: String,
        /// Parser message.
        reason: String,
    },
    /// The global subscriber could not be installed.
    #[error("cannot install tracing subscriber: {0}")]
    Subscriber(String),
    /// The metrics recorder could not be installed.
    #[error("cannot install metrics recorder: {0}")]
    Metrics(String),
}
