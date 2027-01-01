//! The retention job (ADR-0017): every `retention.interval`, and on demand from the admin page,
//! it adds new items to the daily counters, deletes data past its retention time in bounded
//! batches, removes the deleted items from search and records what it did.
//!
//! Runs are serialized across replicas by a Postgres advisory lock.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sqlx::PgPool;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;
use wireroom_core::{RetentionSettings, RetentionTarget};
use wireroom_search::SearchIndex;
use wireroom_storage::StorageError;
use wireroom_storage::retention::{self as store, RetentionLock, RunRecord};

/// Why a run started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The interval elapsed.
    Schedule,
    /// Requested from the admin page.
    Manual,
}

impl Trigger {
    fn as_str(self) -> &'static str {
        match self {
            Self::Schedule => "schedule",
            Self::Manual => "manual",
        }
    }
}

/// Search documents removed per request.
const SEARCH_BATCH: i64 = 1_000;

/// The retention job.
pub struct RetentionJob {
    pool: PgPool,
    search: Arc<dyn SearchIndex>,
    defaults: RetentionSettings,
    batch: u32,
    max_rows: u64,
}

impl RetentionJob {
    /// A job over `pool` and `search` with the YAML `defaults`.
    pub fn new(
        pool: PgPool,
        search: Arc<dyn SearchIndex>,
        defaults: RetentionSettings,
        batch: u32,
        max_rows: u64,
    ) -> Self {
        Self {
            pool,
            search,
            defaults,
            batch,
            max_rows,
        }
    }

    /// The YAML defaults.
    pub fn defaults(&self) -> &RetentionSettings {
        &self.defaults
    }

    /// Database pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Runs every `interval` (first run after a minute) until `cancel`.
    pub async fn run_periodically(self: Arc<Self>, interval: Duration, cancel: CancellationToken) {
        let mut next = tokio::time::Instant::now() + Duration::from_secs(60).min(interval);
        loop {
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep_until(next) => {}
            }
            next = tokio::time::Instant::now() + interval;
            match self.run_once(Trigger::Schedule).await {
                Ok(Some(run)) => log_run(&run),
                Ok(None) => tracing::debug!("retention run skipped: another run holds the lock"),
                Err(e) => tracing::warn!(error = %e, "retention run failed"),
            }
        }
    }

    /// One run. `None` if another run (another replica, or the admin page) is in progress.
    pub async fn run_once(&self, trigger: Trigger) -> Result<Option<RunRecord>, StorageError> {
        let Some(lock) = RetentionLock::try_acquire(&self.pool).await? else {
            return Ok(None);
        };
        let result = self.run_locked(trigger).await;
        if let Err(e) = lock.release().await {
            tracing::warn!(error = %e, "cannot release the retention lock");
        }
        result.map(Some)
    }

    async fn run_locked(&self, trigger: Trigger) -> Result<RunRecord, StorageError> {
        let started = Instant::now();
        let started_at = OffsetDateTime::now_utc();
        let settings = store::load_settings(&self.pool, &self.defaults).await?;
        let db_bytes = store::database_bytes(&self.pool).await?;
        let pressure = settings.under_pressure(db_bytes);
        metrics::gauge!("wireroom_database_bytes").set(to_f64(db_bytes));
        metrics::gauge!("wireroom_retention_pressure").set(if pressure { 1.0 } else { 0.0 });

        let mut deleted: BTreeMap<String, u64> = BTreeMap::new();
        let mut error: Option<String> = None;
        let mut note = |e: StorageError, what: &str| {
            tracing::warn!(error = %e, step = what, "retention step failed");
            error.get_or_insert_with(|| format!("{what}: {e}"));
        };

        // Count new items before anything can delete them.
        match store::rollup_daily_stats(&self.pool).await {
            Ok(n) => {
                deleted.insert("stats_items_counted".into(), n);
            }
            Err(e) => note(e, "daily_stats rollup"),
        }

        if !settings.paused {
            let effective = settings.effective(pressure);
            for target in RetentionTarget::ALL {
                let Some(keep) = effective.get(&target).copied().flatten() else {
                    continue;
                };
                match self.prune(target, keep).await {
                    Ok(n) => {
                        metrics::counter!("wireroom_retention_deleted_total", "target" => target.as_str())
                            .increment(n);
                        deleted.insert(target.as_str().into(), n);
                    }
                    Err(e) => note(e, target.as_str()),
                }
                if target == RetentionTarget::News {
                    match self
                        .repeat(|batch| store::prune_clusters(&self.pool, keep, batch))
                        .await
                    {
                        Ok(n) => {
                            deleted.insert("clusters".into(), n);
                        }
                        Err(e) => note(e, "clusters"),
                    }
                }
            }
        }

        match self.drain_search().await {
            Ok(n) => {
                deleted.insert("search_documents".into(), n);
            }
            Err(e) => {
                tracing::warn!(error = %e, "search deletions failed; retried next run");
                error.get_or_insert_with(|| format!("search: {e}"));
            }
        }

        let run = RunRecord {
            started_at,
            finished_at: OffsetDateTime::now_utc(),
            trigger: trigger.as_str().into(),
            paused: settings.paused,
            pressure,
            db_bytes,
            deleted,
            error,
        };
        store::record_run(&self.pool, &run).await?;
        metrics::histogram!("wireroom_retention_run_seconds")
            .record(started.elapsed().as_secs_f64());
        Ok(run)
    }

    /// Calls a batched delete until it deletes less than a batch or the per-run cap is reached.
    async fn repeat<F, Fut>(&self, mut step: F) -> Result<u64, StorageError>
    where
        F: FnMut(u32) -> Fut,
        Fut: std::future::Future<Output = Result<u64, StorageError>>,
    {
        let mut total = 0;
        while total < self.max_rows {
            let n = step(self.batch).await?;
            total += n;
            if n < u64::from(self.batch) {
                break;
            }
        }
        Ok(total)
    }

    async fn prune(&self, target: RetentionTarget, keep: u64) -> Result<u64, StorageError> {
        let pool = &self.pool;
        match target {
            RetentionTarget::News => self.repeat(|b| store::prune_news(pool, keep, b)).await,
            RetentionTarget::Flights => self.repeat(|b| store::prune_flights(pool, keep, b)).await,
            RetentionTarget::Events => self.repeat(|b| store::prune_events(pool, keep, b)).await,
            RetentionTarget::DedupeKeys => {
                self.repeat(|b| store::prune_dedupe_keys(pool, keep, b))
                    .await
            }
            RetentionTarget::Outbox => self.repeat(|b| store::prune_outbox(pool, keep, b)).await,
            RetentionTarget::QuoteTicks => {
                let mut total = 0;
                // Whole chunks, then batches; stops once nothing more can go this run.
                while total < self.max_rows {
                    let n = store::prune_quote_ticks(pool, keep, self.batch).await?;
                    total += n;
                    if n == 0 {
                        break;
                    }
                }
                Ok(total)
            }
            RetentionTarget::Candles => store::prune_candles(pool, keep).await,
            RetentionTarget::DailyStats => store::prune_daily_stats(pool, keep).await,
        }
    }

    async fn drain_search(&self) -> Result<u64, String> {
        let mut total = 0;
        loop {
            let ids = store::pending_search_deletions(&self.pool, SEARCH_BATCH)
                .await
                .map_err(|e| e.to_string())?;
            if ids.is_empty() {
                return Ok(total);
            }
            self.search.delete(&ids).await.map_err(|e| e.to_string())?;
            store::ack_search_deletions(&self.pool, &ids)
                .await
                .map_err(|e| e.to_string())?;
            total += ids.len() as u64;
        }
    }
}

fn log_run(run: &RunRecord) {
    let removed: u64 = run
        .deleted
        .iter()
        .filter(|(k, _)| k.as_str() != "stats_items_counted")
        .map(|(_, v)| v)
        .sum();
    if removed > 0 || run.error.is_some() {
        tracing::info!(
            deleted = ?run.deleted,
            pressure = run.pressure,
            paused = run.paused,
            db_bytes = run.db_bytes,
            error = run.error.as_deref(),
            "retention run finished"
        );
    } else {
        tracing::debug!(db_bytes = run.db_bytes, "retention run: nothing to delete");
    }
}

#[allow(clippy::cast_precision_loss)] // gauge value
fn to_f64(v: u64) -> f64 {
    v as f64
}
