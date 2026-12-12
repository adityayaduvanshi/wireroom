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

/// NATS image; keep in sync with `docker-compose.yml`.
pub const NATS_IMAGE: (&str, &str) = ("nats", "2.15-alpine");

/// Redis image; keep in sync with `docker-compose.yml`.
pub const REDIS_IMAGE: (&str, &str) = ("redis", "8.6-alpine");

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
            .with_env_var("POSTGRES_USER", "wireroom")
            .with_env_var("POSTGRES_PASSWORD", "wireroom")
            .with_env_var("POSTGRES_DB", "wireroom")
            .start()
            .await?;
        let host = container.get_host().await?;
        let port = container.get_host_port_ipv4(5432).await?;
        Ok(Self {
            _container: container,
            url: format!("postgres://wireroom:wireroom@{host}:{port}/wireroom"),
        })
    }

    /// Connection URL for the `wireroom` database.
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// A running NATS server with JetStream enabled.
pub struct TestNats {
    _container: ContainerAsync<GenericImage>,
    url: String,
}

impl TestNats {
    /// Starts a fresh server.
    pub async fn start() -> Result<Self, TestkitError> {
        let (name, tag) = NATS_IMAGE;
        let container = GenericImage::new(name, tag)
            .with_exposed_port(4222.tcp())
            .with_wait_for(WaitFor::message_on_either_std("Server is ready"))
            .with_cmd(["-js"])
            .start()
            .await?;
        let host = container.get_host().await?;
        let port = container.get_host_port_ipv4(4222).await?;
        Ok(Self {
            _container: container,
            url: format!("nats://{host}:{port}"),
        })
    }

    /// Client URL.
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// A running Redis server.
pub struct TestRedis {
    _container: ContainerAsync<GenericImage>,
    url: String,
}

impl TestRedis {
    /// Starts a fresh server.
    pub async fn start() -> Result<Self, TestkitError> {
        let (name, tag) = REDIS_IMAGE;
        let container = GenericImage::new(name, tag)
            .with_exposed_port(6379.tcp())
            .with_wait_for(WaitFor::message_on_stdout("Ready to accept connections"))
            .start()
            .await?;
        let host = container.get_host().await?;
        let port = container.get_host_port_ipv4(6379).await?;
        Ok(Self {
            _container: container,
            url: format!("redis://{host}:{port}/0"),
        })
    }

    /// Client URL.
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// Meilisearch image; keep in sync with `docker-compose.yml`.
pub const MEILI_IMAGE: (&str, &str) = ("getmeili/meilisearch", "v1.60");

/// Master key used by [`TestMeili`].
pub const MEILI_TEST_KEY: &str = "wireroom-test-master-key";

/// A running Meilisearch server.
pub struct TestMeili {
    _container: ContainerAsync<GenericImage>,
    url: String,
}

impl TestMeili {
    /// Starts a fresh server with [`MEILI_TEST_KEY`].
    pub async fn start() -> Result<Self, TestkitError> {
        let (name, tag) = MEILI_IMAGE;
        let container = GenericImage::new(name, tag)
            .with_exposed_port(7700.tcp())
            .with_wait_for(WaitFor::message_on_either_std("Server listening on"))
            .with_env_var("MEILI_MASTER_KEY", MEILI_TEST_KEY)
            .with_env_var("MEILI_NO_ANALYTICS", "true")
            .with_env_var("MEILI_ENV", "development")
            .start()
            .await?;
        let host = container.get_host().await?;
        let port = container.get_host_port_ipv4(7700).await?;
        Ok(Self {
            _container: container,
            url: format!("http://{host}:{port}"),
        })
    }

    /// Base URL.
    pub fn url(&self) -> &str {
        &self.url
    }
}
