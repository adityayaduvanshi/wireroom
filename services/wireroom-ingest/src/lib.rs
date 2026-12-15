//! `wireroom-ingest` library: the distributed poll scheduler and source hot reload.
//!
//! The binary (`main.rs`) wires these to configuration, Postgres, NATS and Redis.

pub mod reload;
pub mod scheduler;
pub mod streams;

use std::num::NonZeroU32;
use std::sync::Arc;

use wireroom_config::{AppConfig, RateLimitBackend};
use wireroom_sources::{DomainLimiter, FetchContext, MemoryLimiter, RedisLimiter, SourceError};

pub use reload::{ReloadError, load_and_sync, reload, spawn_watcher};
pub use scheduler::{PollOutcome, RegistryHandle, Scheduler};
pub use streams::StreamSupervisor;

/// Builds the configured per-domain limiter. Returns the Redis limiter separately so callers can
/// register its readiness check.
pub async fn build_limiter(
    config: &AppConfig,
) -> Result<(Arc<dyn DomainLimiter>, Option<Arc<RedisLimiter>>), SourceError> {
    let per_minute =
        NonZeroU32::new(config.fetch.per_domain.requests_per_minute).unwrap_or(NonZeroU32::MIN);
    let overrides = &config.fetch.per_domain.overrides;
    match config.fetch.per_domain.backend {
        RateLimitBackend::Memory => Ok((
            Arc::new(MemoryLimiter::new(per_minute).with_overrides(overrides)),
            None,
        )),
        RateLimitBackend::Redis => {
            let redis = Arc::new(
                RedisLimiter::connect(config.redis.url.expose().as_str(), per_minute)
                    .await?
                    .with_overrides(overrides),
            );
            Ok((Arc::clone(&redis) as Arc<dyn DomainLimiter>, Some(redis)))
        }
    }
}

/// Builds the shared fetch context.
pub fn build_fetch_context(
    config: &AppConfig,
    limiter: Arc<dyn DomainLimiter>,
) -> Result<Arc<FetchContext>, SourceError> {
    let calendar = wireroom_config::load_markets(&config.markets.calendar_file)
        .map_err(|e| SourceError::new(wireroom_sources::ErrorKind::Definition, e.to_string()))?;
    Ok(Arc::new(
        FetchContext::new(config.fetch.clone(), limiter)?.with_calendar(Arc::new(calendar)),
    ))
}

/// A lease owner id unique to this process.
pub fn replica_id() -> String {
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "ingest".to_owned());
    format!("{host}-{}", ulid::Ulid::generate())
}
