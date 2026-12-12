//! Per-client fixed-window rate limiting with `RateLimit-*` headers.
//!
//! Counters live in Redis (shared by all gateway replicas) or in memory (single replica). If
//! Redis is unreachable the limiter fails open: availability of a public read API is preferred
//! over strict limiting, and the error is logged and counted.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::extract::{Request, State};
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use fred::prelude::KeysInterface;
use fred::types::ExpireOptions;
use tokio::sync::Mutex;

use crate::identity::ClientIdentity;
use crate::problem::Problem;

/// Counts hits per key and window.
#[async_trait]
pub(crate) trait WindowCounter: Send + Sync {
    /// Increments the counter of `key` in window `window` and returns the new count.
    async fn hit(&self, key: &str, window: i64, window_ms: i64) -> Result<i64, String>;
}

/// Process-local counters.
#[derive(Default)]
pub(crate) struct MemoryCounter {
    counts: Mutex<HashMap<String, (i64, i64)>>,
}

#[async_trait]
impl WindowCounter for MemoryCounter {
    async fn hit(&self, key: &str, window: i64, _window_ms: i64) -> Result<i64, String> {
        let mut counts = self.counts.lock().await;
        if counts.len() > 100_000 {
            counts.retain(|_, (w, _)| *w >= window);
        }
        let entry = counts.entry(key.to_owned()).or_insert((window, 0));
        if entry.0 != window {
            *entry = (window, 0);
        }
        entry.1 += 1;
        Ok(entry.1)
    }
}

/// Redis counters (`INCR` + `PEXPIRE NX`).
pub(crate) struct RedisCounter {
    client: fred::clients::Client,
}

impl RedisCounter {
    pub(crate) fn new(client: fred::clients::Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl WindowCounter for RedisCounter {
    async fn hit(&self, key: &str, window: i64, window_ms: i64) -> Result<i64, String> {
        let key = format!("wireroom:ratelimit:api:{key}:{window}");
        let count: i64 = self.client.incr(&key).await.map_err(|e| e.to_string())?;
        let _: i64 = self
            .client
            .pexpire(&key, window_ms * 2, Some(ExpireOptions::NX))
            .await
            .map_err(|e| e.to_string())?;
        Ok(count)
    }
}

/// The limiter shared by all requests.
pub(crate) struct RateLimiter {
    counter: Arc<dyn WindowCounter>,
    limit: u32,
    window: Duration,
}

impl RateLimiter {
    pub(crate) fn new(counter: Arc<dyn WindowCounter>, limit_per_minute: u32) -> Self {
        Self {
            counter,
            limit: limit_per_minute.max(1),
            window: Duration::from_secs(60),
        }
    }
}

fn header(value: &dyn std::fmt::Display) -> HeaderValue {
    HeaderValue::from_str(&value.to_string()).unwrap_or_else(|_| HeaderValue::from_static("0"))
}

/// Middleware: counts the request against the client's window; 429 when over the limit.
pub(crate) async fn limit(
    State(limiter): State<Arc<RateLimiter>>,
    client: ClientIdentity,
    request: Request,
    next: Next,
) -> Response {
    let window_ms = i64::try_from(limiter.window.as_millis()).unwrap_or(60_000);
    let now_ms = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(i64::MAX);
    let window = now_ms / window_ms;
    let reset_s = u64::try_from(((window + 1) * window_ms - now_ms + 999) / 1000).unwrap_or(60);
    let count = match limiter
        .counter
        .hit(&client.ip.to_string(), window, window_ms)
        .await
    {
        Ok(count) => count,
        Err(e) => {
            metrics::counter!("wireroom_gateway_ratelimit_errors_total").increment(1);
            tracing::warn!(error = %e, "rate limiter unavailable; allowing request");
            return next.run(request).await;
        }
    };
    let limit = i64::from(limiter.limit);
    let mut response = if count > limit {
        metrics::counter!("wireroom_gateway_rate_limited_total").increment(1);
        Problem::rate_limited(reset_s).into_response()
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    headers.insert("ratelimit-limit", header(&limit));
    headers.insert("ratelimit-remaining", header(&(limit - count).max(0)));
    headers.insert("ratelimit-reset", header(&reset_s));
    headers.insert(
        "ratelimit-policy",
        header(&format!("{limit};w={}", limiter.window.as_secs())),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn memory_counter_resets_per_window() {
        let c = MemoryCounter::default();
        assert_eq!(c.hit("a", 1, 60_000).await.unwrap(), 1);
        assert_eq!(c.hit("a", 1, 60_000).await.unwrap(), 2);
        assert_eq!(c.hit("b", 1, 60_000).await.unwrap(), 1);
        assert_eq!(c.hit("a", 2, 60_000).await.unwrap(), 1);
    }
}
