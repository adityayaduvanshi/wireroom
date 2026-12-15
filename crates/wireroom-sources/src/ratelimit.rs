//! Per-domain request rate limiting (politeness).

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU32;
use std::time::Duration;

use async_trait::async_trait;
use fred::prelude::{ClientLike, Config as RedisClientConfig, KeysInterface};
use fred::types::ExpireOptions;
use governor::{DefaultDirectRateLimiter, DefaultKeyedRateLimiter, Quota, RateLimiter};
use wireroom_telemetry::ReadinessCheck;

use crate::error::{ErrorKind, SourceError};

/// Waits until a request to `domain` is allowed.
#[async_trait]
pub trait DomainLimiter: Send + Sync {
    /// Resolves when the caller may send one request to `domain`.
    async fn acquire(&self, domain: &str) -> Result<(), SourceError>;
}

/// The override that applies to `host` (exact domain or a parent domain).
fn override_for<'a, T>(overrides: &'a HashMap<String, T>, host: &str) -> Option<&'a T> {
    let mut candidate = host;
    loop {
        if let Some(v) = overrides.get(candidate) {
            return Some(v);
        }
        candidate = candidate.split_once('.')?.1;
    }
}

/// Process-local GCRA limiter (`governor`); correct for a single ingest replica.
pub struct MemoryLimiter {
    inner: DefaultKeyedRateLimiter<String>,
    overrides: HashMap<String, DefaultDirectRateLimiter>,
}

impl MemoryLimiter {
    /// Allows `per_minute` requests per domain per minute (bursts up to that many).
    pub fn new(per_minute: NonZeroU32) -> Self {
        Self {
            inner: RateLimiter::keyed(Quota::per_minute(per_minute)),
            overrides: HashMap::new(),
        }
    }

    /// Different budgets for some domains (domain → requests per minute).
    #[must_use]
    pub fn with_overrides(mut self, overrides: &BTreeMap<String, u32>) -> Self {
        self.overrides = overrides
            .iter()
            .filter_map(|(d, n)| {
                NonZeroU32::new(*n).map(|n| {
                    (
                        d.to_ascii_lowercase(),
                        RateLimiter::direct(Quota::per_minute(n)),
                    )
                })
            })
            .collect();
        self
    }
}

#[async_trait]
impl DomainLimiter for MemoryLimiter {
    async fn acquire(&self, domain: &str) -> Result<(), SourceError> {
        match override_for(&self.overrides, domain) {
            Some(limiter) => limiter.until_ready().await,
            None => self.inner.until_key_ready(&domain.to_owned()).await,
        }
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
    overrides: HashMap<String, i64>,
    prefix: String,
}

fn per_window(per_minute: u32) -> i64 {
    (i64::from(per_minute) + 5) / 6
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
        Ok(Self {
            client,
            per_window: per_window(per_minute.get()),
            overrides: HashMap::new(),
            prefix: "wireroom:ratelimit:domain".into(),
        })
    }

    /// Different budgets for some domains (domain → requests per minute).
    #[must_use]
    pub fn with_overrides(mut self, overrides: &BTreeMap<String, u32>) -> Self {
        self.overrides = overrides
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(d, n)| (d.to_ascii_lowercase(), per_window(*n)))
            .collect();
        self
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
            let budget = override_for(&self.overrides, domain)
                .copied()
                .unwrap_or(self.per_window);
            if count <= budget {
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

    #[tokio::test]
    async fn overrides_apply_to_domains_and_subdomains() {
        let limiter = MemoryLimiter::new(NonZeroU32::new(1).unwrap())
            .with_overrides(&[("finnhub.io".to_owned(), 6000)].into());
        let started = std::time::Instant::now();
        for _ in 0..20 {
            limiter.acquire("api.finnhub.io").await.unwrap();
        }
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(override_for(&limiter.overrides, "finnhub.io").is_some());
        assert!(override_for(&limiter.overrides, "notfinnhub.io").is_none());
    }
}
