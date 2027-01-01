//! PostgreSQL storage for Wireroom (TimescaleDB + PostGIS).
//!
//! * [`connect_lazy`]: a pool that connects on first use, so services start (and report
//!   not-ready) while the database is down.
//! * [`migrate`] / [`revert_last`]: embedded, reversible `sqlx` migrations from `migrations/`.
//! * [`taxonomy`]: synchronizes the YAML taxonomy into its tables.
//! * [`sources`]: source mirror, poll leases (`FOR UPDATE SKIP LOCKED`) and health.
//! * [`items`]: idempotent item upsert with dedupe keys and a transactional outbox row.
//! * [`outbox`]: relay support for the outbox.
//! * [`retention`]: retention settings, size measurement and batched pruning.
//! * [`PostgresReadiness`]: `/readyz` check.

pub mod clusters;
pub mod items;
pub mod outbox;
pub mod query;
pub mod quotes;
pub mod retention;
pub mod sources;
pub mod taxonomy;

use async_trait::async_trait;
use sqlx::PgPool;
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use wireroom_config::DatabaseConfig;
use wireroom_telemetry::ReadinessCheck;

/// Embedded migrations (`migrations/` at the workspace root).
pub static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

/// Storage operation failed.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// Invalid connection settings.
    #[error("invalid database configuration: {0}")]
    Config(String),
    /// Query or connection failure.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    /// Migration failure.
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// Stored JSON did not match the expected shape.
    #[error("cannot (de)serialize stored document: {0}")]
    Json(#[from] serde_json::Error),
}

/// Creates a lazily connecting pool from configuration.
pub fn connect_lazy(config: &DatabaseConfig) -> Result<PgPool, StorageError> {
    let options: PgConnectOptions = config
        .url
        .expose()
        .as_str()
        .parse()
        .map_err(|e: sqlx::Error| StorageError::Config(e.to_string()))?;
    let options = options.application_name("wireroom");
    Ok(PgPoolOptions::new()
        .max_connections(config.max_connections)
        .min_connections(config.min_connections)
        .acquire_timeout(config.acquire_timeout.get())
        .connect_lazy_with(options))
}

/// Applies all pending migrations.
pub async fn migrate(pool: &PgPool) -> Result<(), StorageError> {
    MIGRATOR.run(pool).await?;
    tracing::info!("database schema is up to date");
    Ok(())
}

/// Reverts the most recently applied migration. Returns its version, or `None` if none applied.
pub async fn revert_last(pool: &PgPool) -> Result<Option<i64>, StorageError> {
    let applied: Option<i64> =
        sqlx::query_scalar!("SELECT max(version) FROM _sqlx_migrations WHERE success")
            .fetch_one(pool)
            .await?;
    let Some(last) = applied else { return Ok(None) };
    let previous: Option<i64> = sqlx::query_scalar!(
        "SELECT max(version) FROM _sqlx_migrations WHERE success AND version < $1",
        last
    )
    .fetch_one(pool)
    .await?;
    MIGRATOR.undo(pool, previous.unwrap_or(0)).await?;
    Ok(Some(last))
}

/// `/readyz` check: runs `SELECT 1`.
#[derive(Clone)]
pub struct PostgresReadiness {
    pool: PgPool,
}

impl PostgresReadiness {
    /// Wraps a pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ReadinessCheck for PostgresReadiness {
    fn name(&self) -> &'static str {
        "postgres"
    }

    async fn check(&self) -> Result<(), String> {
        sqlx::query_scalar!("SELECT 1 AS one")
            .fetch_one(&self.pool)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}
