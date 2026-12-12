//! Test helpers: disposable infrastructure containers (via `testcontainers`) and fixtures.
//!
//! Containers are removed when the returned handle is dropped. Tests using them need a running
//! Docker daemon.

use testcontainers::core::wait::LogWaitStrategy;
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};

/// Postgres image with TimescaleDB and PostGIS; keep in sync with `docker-compose.yml`.
pub const POSTGRES_IMAGE: (&str, &str) = ("timescale/timescaledb-ha", "pg18.7-ts2.32.3");

/// Starting a test container failed.
#[derive(Debug, thiserror::Error)]
#[error("test container error: {0}")]
pub struct TestkitError(#[from] testcontainers::TestcontainersError);

/// A running Postgres (TimescaleDB + PostGIS) container.
pub struct TestPostgres {
    _container: ContainerAsync<GenericImage>,
    url: String,
}

impl TestPostgres {
    /// Starts a fresh database. Waits until the server has restarted after initialization.
    pub async fn start() -> Result<Self, TestkitError> {
        let (name, tag) = POSTGRES_IMAGE;
        let container = GenericImage::new(name, tag)
            .with_exposed_port(5432.tcp())
            // The entrypoint starts a temporary server for init scripts, then the real one.
            .with_wait_for(WaitFor::log(
                LogWaitStrategy::stdout_or_stderr("database system is ready to accept connections")
                    .with_times(2),
            ))
            .with_env_var("POSTGRES_USER", "pulse")
            .with_env_var("POSTGRES_PASSWORD", "pulse")
            .with_env_var("POSTGRES_DB", "pulse")
            .start()
            .await?;
        let host = container.get_host().await?;
        let port = container.get_host_port_ipv4(5432).await?;
        Ok(Self {
            _container: container,
            url: format!("postgres://pulse:pulse@{host}:{port}/pulse"),
        })
    }

    /// Connection URL for the `pulse` database.
    pub fn url(&self) -> &str {
        &self.url
    }
}
