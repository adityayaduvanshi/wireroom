//! Distributed poll scheduler.
//!
//! Every replica runs the same loop: claim due sources from Postgres with
//! `FOR UPDATE SKIP LOCKED` (a lease, so no two replicas poll one source), poll them with bounded
//! concurrency, publish new raw items, then record the outcome, which releases the lease and
//! schedules the next poll (adaptive interval on success; exponential backoff and the circuit
//! breaker on failure).

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use sqlx::PgPool;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use wireroom_bus::RawSink;
use wireroom_config::{FetchConfig, IngestConfig};
use wireroom_sources::policy::{next_interval, on_failure};
use wireroom_sources::{
    Conditional, ErrorKind, FetchContext, SeenSet, SourceError, SourceKind, SourceRegistry,
    SourceState,
};
use wireroom_storage::sources::{
    ClaimedSource, PollFailure, PollSuccess, claim_due_sources, record_poll_deferred,
    record_poll_failure, record_poll_success, release_lease,
};

/// Shared, hot-swappable source registry.
pub type RegistryHandle = Arc<RwLock<SourceRegistry>>;

/// Result of polling one source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollOutcome {
    /// Polled successfully; this many new items were published.
    Published(u32),
    /// `304 Not Modified`.
    NotModified,
    /// The poll failed.
    Failed(String),
    /// The source is no longer configured on this replica.
    Skipped,
    /// robots.txt allows visits only later; the poll was postponed until then.
    Deferred(Duration),
}

/// The scheduler.
pub struct Scheduler {
    pool: PgPool,
    registry: RegistryHandle,
    fetch: Arc<FetchContext>,
    sink: Arc<dyn RawSink>,
    ingest: IngestConfig,
    owner: String,
}

impl Scheduler {
    /// Creates a scheduler; `owner` identifies this replica in leases.
    pub fn new(
        pool: PgPool,
        registry: RegistryHandle,
        fetch: Arc<FetchContext>,
        sink: Arc<dyn RawSink>,
        ingest: IngestConfig,
        owner: String,
    ) -> Self {
        Self {
            pool,
            registry,
            fetch,
            sink,
            ingest,
            owner,
        }
    }

    /// Lease owner id of this replica.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    fn fetch_config(&self) -> &FetchConfig {
        self.fetch.config()
    }

    fn known_ids(&self) -> Vec<String> {
        // Stream sources are run by the stream supervisor, not polled.
        self.registry.read().map_or_else(
            |_| Vec::new(),
            |r| {
                r.iter()
                    .filter(|s| s.source.kind() == SourceKind::Poll)
                    .map(|s| s.definition.id.to_string())
                    .collect()
            },
        )
    }

    async fn claim(&self, limit: usize) -> Vec<ClaimedSource> {
        if limit == 0 {
            return Vec::new();
        }
        let ids = self.known_ids();
        match claim_due_sources(
            &self.pool,
            &self.owner,
            &ids,
            i64::try_from(limit).unwrap_or(i64::MAX),
            self.ingest.lease.get(),
        )
        .await
        {
            Ok(claimed) => claimed,
            Err(e) => {
                tracing::warn!(error = %e, "cannot claim due sources");
                Vec::new()
            }
        }
    }

    /// Runs until `cancel`, then waits for in-flight polls to finish.
    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        let concurrency = usize::try_from(self.ingest.concurrency).unwrap_or(1).max(1);
        let permits = Arc::new(Semaphore::new(concurrency));
        let mut tasks = JoinSet::new();
        let mut tick = tokio::time::interval(self.ingest.tick.get());
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tracing::info!(owner = %self.owner, concurrency, "scheduler started");
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                _ = tick.tick() => {}
            }
            while tasks.try_join_next().is_some() {}
            for claimed in self.claim(permits.available_permits()).await {
                let Ok(permit) = Arc::clone(&permits).acquire_owned().await else {
                    break;
                };
                let this = Arc::clone(&self);
                tasks.spawn(async move { this.poll_claimed(claimed, Some(permit)).await });
            }
            metrics::gauge!("wireroom_ingest_inflight_polls").set(
                u32::try_from(concurrency - permits.available_permits()).map_or(0.0, f64::from),
            );
        }
        tracing::info!(
            inflight = tasks.len(),
            "scheduler stopping; waiting for in-flight polls"
        );
        while tasks.join_next().await.is_some() {}
    }

    /// Claims and polls every currently due source once (tests and `wireroom-admin`).
    pub async fn run_once(self: &Arc<Self>) -> Vec<(String, PollOutcome)> {
        let claimed = self
            .claim(usize::try_from(self.ingest.concurrency).unwrap_or(1).max(1) * 64)
            .await;
        let mut tasks = JoinSet::new();
        for c in claimed {
            let this = Arc::clone(self);
            tasks.spawn(async move {
                let id = c.source_id.clone();
                (id, this.poll_claimed(c, None).await)
            });
        }
        let mut out = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            if let Ok(result) = joined {
                out.push(result);
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    async fn poll_claimed(
        &self,
        claimed: ClaimedSource,
        _permit: Option<OwnedSemaphorePermit>,
    ) -> PollOutcome {
        let registered = self
            .registry
            .read()
            .ok()
            .and_then(|r| r.get(&claimed.source_id).cloned());
        let Some(registered) = registered else {
            if let Err(e) = release_lease(&self.pool, &claimed.source_id, &self.owner).await {
                tracing::warn!(source = %claimed.source_id, error = %e, "cannot release lease");
            }
            return PollOutcome::Skipped;
        };
        let source_id = claimed.source_id.clone();
        let (min, max) = registered.definition.poll_bounds(&self.fetch_config().poll);
        let mut state = SourceState {
            conditional: Conditional {
                etag: claimed.etag.clone(),
                last_modified: claimed.last_modified.clone(),
            },
            seen: SeenSet::from_keys(claimed.seen_guids.clone()),
            seen_capacity: usize::try_from(self.ingest.seen_guid_capacity).unwrap_or(500),
            last_status: None,
            last_latency: Duration::ZERO,
        };
        let started = Instant::now();
        let result = registered.source.poll(&self.fetch, &mut state).await;
        let result = match result {
            Ok(items) => self
                .publish(&items)
                .await
                .map(|published| (published, items.len())),
            Err(e) => Err(e),
        };
        let elapsed = started.elapsed();
        metrics::histogram!("wireroom_ingest_fetch_seconds", "source" => source_id.clone())
            .record(elapsed.as_secs_f64());

        match result {
            Ok((published, fetched_new)) => {
                let new = u32::try_from(fetched_new).unwrap_or(u32::MAX);
                let not_modified = state.last_status == Some(304);
                let success = PollSuccess {
                    interval: registered
                        .source
                        .interval_hint(&self.fetch, time::OffsetDateTime::now_utc())
                        .map_or_else(
                            || next_interval(claimed.interval, min, max, new),
                            |hint| hint.clamp(min, max),
                        ),
                    etag: state.conditional.etag.clone(),
                    last_modified: state.conditional.last_modified.clone(),
                    seen_guids: state.seen.keys(),
                    status: state.last_status,
                    latency: elapsed,
                    new_items: published,
                };
                if let Err(e) =
                    record_poll_success(&self.pool, &source_id, &self.owner, &success).await
                {
                    tracing::warn!(source = %source_id, error = %e, "cannot record poll success");
                }
                let outcome = if not_modified { "not_modified" } else { "ok" };
                metrics::counter!("wireroom_ingest_polls_total", "source" => source_id.clone(), "outcome" => outcome).increment(1);
                metrics::counter!("wireroom_ingest_items_total", "source" => source_id.clone())
                    .increment(u64::from(published));
                metrics::gauge!("wireroom_ingest_last_success_timestamp_seconds", "source" => source_id.clone())
                    .set(unix_now_secs());
                metrics::gauge!("wireroom_ingest_circuit_open", "source" => source_id.clone())
                    .set(0.0);
                tracing::debug!(source = %source_id, published, interval_s = success.interval.as_secs(), "polled");
                if not_modified {
                    PollOutcome::NotModified
                } else {
                    PollOutcome::Published(published)
                }
            }
            Err(error) => {
                self.fail(&claimed, &source_id, min, max, elapsed, &state, &error)
                    .await
            }
        }
    }

    #[allow(clippy::too_many_arguments)] // one call site; a struct would only rename these
    async fn fail(
        &self,
        claimed: &ClaimedSource,
        source_id: &str,
        min: Duration,
        max: Duration,
        elapsed: Duration,
        state: &SourceState,
        error: &SourceError,
    ) -> PollOutcome {
        if error.kind == ErrorKind::OutsideVisitTime {
            // Not a failure: the site asks to be visited later. A minute of slack lands the next
            // poll inside the window.
            let retry_in = error.retry_after.unwrap_or(max) + Duration::from_secs(60);
            if let Err(e) = record_poll_deferred(&self.pool, source_id, &self.owner, retry_in).await
            {
                tracing::warn!(source = %source_id, error = %e, "cannot defer poll");
            }
            metrics::counter!("wireroom_ingest_polls_total", "source" => source_id.to_owned(), "outcome" => "deferred").increment(1);
            tracing::info!(source = %source_id, retry_in_s = retry_in.as_secs(), "poll deferred to the robots.txt visit window");
            return PollOutcome::Deferred(retry_in);
        }
        let failures = claimed.consecutive_failures + 1;
        let breaker = &self.fetch_config().circuit_breaker;
        let decision = on_failure(
            failures,
            min,
            max,
            error.retry_after,
            breaker.failure_threshold,
            breaker.cooldown.get(),
        );
        let failure = PollFailure {
            retry_in: decision.retry_in,
            circuit_open_for: decision.circuit_open_for,
            kind: error.kind.as_str().to_owned(),
            message: error.message.clone(),
            status: error.status.or(state.last_status),
            latency: elapsed,
        };
        if let Err(e) = record_poll_failure(&self.pool, source_id, &self.owner, &failure).await {
            tracing::warn!(source = %source_id, error = %e, "cannot record poll failure");
        }
        metrics::counter!(
            "wireroom_ingest_polls_total",
            "source" => source_id.to_owned(),
            "outcome" => "error",
            "error_kind" => error.kind.as_str()
        )
        .increment(1);
        if decision.circuit_open_for.is_some() {
            metrics::gauge!("wireroom_ingest_circuit_open", "source" => source_id.to_owned())
                .set(1.0);
            tracing::warn!(source = %source_id, failures, error = %error, "circuit breaker opened");
        } else {
            tracing::info!(source = %source_id, failures, error = %error, retry_in_s = decision.retry_in.as_secs(), "poll failed");
        }
        PollOutcome::Failed(error.to_string())
    }

    /// Publishes items; returns how many were new to the bus. Any failure fails the poll so the
    /// seen-set and validators are not advanced and the items are fetched again next time.
    async fn publish(&self, items: &[wireroom_core::RawItem]) -> Result<u32, SourceError> {
        let mut published = 0;
        for item in items {
            match self.sink.publish_raw(item).await {
                Ok(p) if !p.duplicate => published += 1,
                Ok(_) => {}
                Err(e) => return Err(SourceError::new(ErrorKind::Bus, e.to_string())),
            }
        }
        Ok(published)
    }
}

/// Current Unix time in seconds as a gauge value.
#[allow(clippy::cast_precision_loss)] // seconds since 1970 fit exactly in f64's 52-bit mantissa
fn unix_now_secs() -> f64 {
    time::OffsetDateTime::now_utc().unix_timestamp() as f64
}
