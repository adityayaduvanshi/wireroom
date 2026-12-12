//! Per-domain request rate limiting (politeness).

use std::num::NonZeroU32;
use std::time::Duration;

use async_trait::async_trait;
use fred::prelude::{ClientLike, Config as RedisClientConfig, KeysInterface};
use fred::types::ExpireOptions;
use governor::{DefaultKeyedRateLimiter, Quota, RateLimiter};
use wireroom_telemetry::ReadinessCheck;

use crate::error::{ErrorKind, SourceError};

/// Waits until a request to `domain` is allowed.
#[async_trait]
pub trait DomainLimiter: Send + Sync {
    /// Resolves when the caller may send one request to `domain`.
    async fn acquire(&self, domain: &str) -> Result<(), SourceError>;
}

/// Process-local GCRA limiter (`governor`); correct for a single ingest replica.
pub struct MemoryLimiter {
    inner: DefaultKeyedRateLimiter<String>,
}

impl MemoryLimiter {
    /// Allows `per_minute` requests per domain per minute (bursts up to that many).
    pub fn new(per_minute: NonZeroU32) -> Self {
        Self {
            inner: RateLimiter::keyed(Quota::per_minute(per_minute)),
        }
    }
}

#[async_trait]
impl DomainLimiter for MemoryLimiter {
    async fn acquire(&self, domain: &str) -> Result<(), SourceError> {
        self.inner.until_key_ready(&domain.to_owned()).await;
        Ok(())
    }
}

/// Window length of the Redis limiter.
const WINDOW: Duration = Duration::from_secs(10);

/// Fixed-window counters in Redis, shared by all ingest replicas. The per-minute budget is split
/// into 10-second windows to avoid minute-boundary bursts.
pub struct RedisLimiter {
    client: fred::clients::Client,
    per_window: i64,
    prefix: String,
}

impl RedisLimiter {
    /// Connects to Redis.
    pub async fn connect(url: &str, per_minute: NonZeroU32) -> Result<Self, SourceError> {
        let config = RedisClientConfig::from_url(url).map_err(|e| {
            SourceError::new(ErrorKind::Definition, format!("invalid redis url: {e}"))
        })?;
        let client = fred::types::Builder::from_config(config)
            .build()
            .map_err(|e| SourceError::new(ErrorKind::Connect, e.to_string()))?;
        client
            .init()
            .await
            .map_err(|e| SourceError::new(ErrorKind::Connect, format!("redis: {e}")))?;
        let per_window = (i64::from(per_minute.get()) + 5) / 6;
        Ok(Self {
            client,
            per_window,
            prefix: "wireroom:ratelimit:domain".into(),
        })
    }

    /// The Redis client (for readiness checks).
    pub fn client(&self) -> fred::clients::Client {
        self.client.clone()
    }
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(i64::MAX)
}

#[async_trait]
impl DomainLimiter for RedisLimiter {
    async fn acquire(&self, domain: &str) -> Result<(), SourceError> {
        let window_ms = i64::try_from(WINDOW.as_millis()).unwrap_or(10_000);
        loop {
            let now = now_ms();
            let window = now / window_ms;
            let key = format!("{}:{domain}:{window}", self.prefix);
            let count: i64 = self
                .client
                .incr(&key)
                .await
                .map_err(|e| SourceError::new(ErrorKind::Connect, format!("redis: {e}")))?;
            // NX: set the expiry once; also repairs keys whose first PEXPIRE was lost.
            let _: i64 = self
                .client
                .pexpire(&key, window_ms * 2, Some(ExpireOptions::NX))
                .await
                .map_err(|e| SourceError::new(ErrorKind::Connect, format!("redis: {e}")))?;
            if count <= self.per_window {
                return Ok(());
            }
            let wait = (window + 1) * window_ms - now;
            tokio::time::sleep(Duration::from_millis(
                u64::try_from(wait.max(1)).unwrap_or(1),
            ))
            .await;
        }
    }
}

/// `/readyz` check for Redis.
pub struct RedisReadiness {
    client: fred::clients::Client,
}

impl RedisReadiness {
    /// Wraps a client.
    pub fn new(client: fred::clients::Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl ReadinessCheck for RedisReadiness {
    fn name(&self) -> &'static str {
        "redis"
    }

    async fn check(&self) -> Result<(), String> {
        self.client
            .ping::<()>(None)
            .await
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[tokio::test]
    async fn memory_limiter_spaces_requests_per_domain() {
        let limiter = MemoryLimiter::new(NonZeroU32::new(600).unwrap()); // 10/s, burst 600
        let start = Instant::now();
        for _ in 0..5 {
            limiter.acquire("a.example").await.unwrap();
        }
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "burst within quota is immediate"
        );

        let slow = MemoryLimiter::new(NonZeroU32::new(1).unwrap());
        slow.acquire("b.example").await.unwrap();
        let blocked =
            tokio::time::timeout(Duration::from_millis(200), slow.acquire("b.example")).await;
        assert!(
            blocked.is_err(),
            "second request in the same minute must wait"
        );
        // Other domains are independent.
        tokio::time::timeout(Duration::from_millis(200), slow.acquire("c.example"))
            .await
            .unwrap()
            .unwrap();
    }
}
