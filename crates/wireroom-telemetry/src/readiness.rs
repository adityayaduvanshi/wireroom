//! Readiness checks evaluated by `/readyz`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Serialize;

/// A dependency check (database, bus, search, cache, ...).
#[async_trait]
pub trait ReadinessCheck: Send + Sync {
    /// Short stable name, used in responses and metric labels.
    fn name(&self) -> &'static str;
    /// Returns `Err(reason)` when the dependency is unusable.
    async fn check(&self) -> Result<(), String>;
}

/// Result of one check.
#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    /// Check name.
    pub name: &'static str,
    /// Whether it passed.
    pub ok: bool,
    /// How long it took.
    pub latency_ms: u64,
    /// Failure reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Aggregated readiness.
#[derive(Debug, Clone, Serialize)]
pub struct ReadinessReport {
    /// `ready`, `not_ready` or `draining`.
    pub status: &'static str,
    /// Per-check results.
    pub checks: Vec<CheckResult>,
}

impl ReadinessReport {
    /// Whether the service should receive traffic.
    pub fn is_ready(&self) -> bool {
        self.status == "ready"
    }
}

/// The set of checks a service registers, plus a draining flag set during shutdown.
#[derive(Clone)]
pub struct Readiness {
    checks: Vec<Arc<dyn ReadinessCheck>>,
    timeout: Duration,
    draining: Arc<AtomicBool>,
}

impl Readiness {
    /// Creates an empty set with a per-check timeout.
    pub fn new(timeout: Duration) -> Self {
        Self {
            checks: Vec::new(),
            timeout,
            draining: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Adds a check.
    #[must_use]
    pub fn with(mut self, check: impl ReadinessCheck + 'static) -> Self {
        self.checks.push(Arc::new(check));
        self
    }

    /// Marks the service as draining: `/readyz` fails from now on so load balancers stop routing.
    pub fn set_draining(&self) {
        self.draining.store(true, Ordering::SeqCst);
    }

    /// Runs all checks concurrently, each bounded by the timeout.
    pub async fn evaluate(&self) -> ReadinessReport {
        let timeout = self.timeout;
        let mut handles = Vec::with_capacity(self.checks.len());
        for check in &self.checks {
            let check = Arc::clone(check);
            handles.push(tokio::spawn(async move {
                let started = Instant::now();
                let outcome = match tokio::time::timeout(timeout, check.check()).await {
                    Ok(result) => result,
                    Err(_) => Err(format!("timed out after {}ms", timeout.as_millis())),
                };
                let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                metrics::gauge!("wireroom_readiness_check_ok", "check" => check.name())
                    .set(if outcome.is_ok() { 1.0 } else { 0.0 });
                CheckResult {
                    name: check.name(),
                    ok: outcome.is_ok(),
                    latency_ms,
                    error: outcome.err(),
                }
            }));
        }
        let mut checks = Vec::with_capacity(handles.len());
        for (handle, check) in handles.into_iter().zip(&self.checks) {
            checks.push(handle.await.unwrap_or_else(|e| CheckResult {
                name: check.name(),
                ok: false,
                latency_ms: 0,
                error: Some(format!("check task failed: {e}")),
            }));
        }
        let status = if self.draining.load(Ordering::SeqCst) {
            "draining"
        } else if checks.iter().all(|c| c.ok) {
            "ready"
        } else {
            "not_ready"
        };
        ReadinessReport { status, checks }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(&'static str, Result<(), String>);

    #[async_trait]
    impl ReadinessCheck for Fixed {
        fn name(&self) -> &'static str {
            self.0
        }
        async fn check(&self) -> Result<(), String> {
            self.1.clone()
        }
    }

    struct Slow;

    #[async_trait]
    impl ReadinessCheck for Slow {
        fn name(&self) -> &'static str {
            "slow"
        }
        async fn check(&self) -> Result<(), String> {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok(())
        }
    }

    #[tokio::test]
    async fn aggregates_results() {
        let ready = Readiness::new(Duration::from_secs(1))
            .with(Fixed("db", Ok(())))
            .evaluate()
            .await;
        assert!(ready.is_ready());

        let report = Readiness::new(Duration::from_secs(1))
            .with(Fixed("db", Ok(())))
            .with(Fixed("bus", Err("connection refused".into())))
            .evaluate()
            .await;
        assert_eq!(report.status, "not_ready");
        assert_eq!(
            report.checks[1].error.as_deref(),
            Some("connection refused")
        );
    }

    #[tokio::test]
    async fn times_out_and_drains() {
        let readiness = Readiness::new(Duration::from_millis(50)).with(Slow);
        let report = readiness.evaluate().await;
        assert!(!report.is_ready());
        assert!(
            report.checks[0]
                .error
                .as_deref()
                .unwrap()
                .contains("timed out")
        );

        let empty = Readiness::new(Duration::from_millis(50));
        assert!(empty.evaluate().await.is_ready());
        empty.set_draining();
        assert_eq!(empty.evaluate().await.status, "draining");
    }
}
