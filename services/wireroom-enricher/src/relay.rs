//! Outbox relay: publishes committed outbox rows to the `ITEMS` stream.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use wireroom_bus::ItemSink;
use wireroom_storage::outbox::{claim_outbox, pending_count, prune_published};

/// How long relayed rows are kept for inspection before pruning.
const KEEP_PUBLISHED_HOURS: i32 = 24;

/// Relays the outbox. Safe to run on every enricher replica (`FOR UPDATE SKIP LOCKED`).
pub struct OutboxRelay {
    pool: PgPool,
    sink: Arc<dyn ItemSink>,
    batch: i64,
    idle: Duration,
}

impl OutboxRelay {
    /// Creates a relay.
    pub fn new(pool: PgPool, sink: Arc<dyn ItemSink>, batch: u32, idle: Duration) -> Self {
        Self {
            pool,
            sink,
            batch: i64::from(batch),
            idle,
        }
    }

    /// Relays one batch; returns how many rows were published.
    pub async fn relay_once(&self) -> Result<usize, wireroom_storage::StorageError> {
        let batch = claim_outbox(&self.pool, self.batch).await?;
        let mut published = Vec::with_capacity(batch.rows.len());
        let mut failed = Vec::new();
        for row in &batch.rows {
            let payload = Bytes::from(serde_json::to_vec(&row.payload)?);
            match self
                .sink
                .publish_item(&row.subject, &row.msg_id, payload)
                .await
            {
                Ok(_) => published.push(row.id),
                Err(e) => {
                    failed.push((row.id, e.to_string()));
                    break; // keep ordering; retry the rest next round
                }
            }
        }
        let count = published.len();
        batch.complete(&published, &failed).await?;
        if !failed.is_empty() {
            metrics::counter!("wireroom_outbox_publish_errors_total").increment(1);
        }
        metrics::counter!("wireroom_outbox_published_total").increment(count as u64);
        Ok(count)
    }

    /// Relays until `cancel`; sleeps `idle` when nothing is pending.
    pub async fn run(self, cancel: CancellationToken) {
        let mut last_prune = std::time::Instant::now();
        loop {
            let relayed = match self.relay_once().await {
                Ok(n) => n,
                Err(e) => {
                    tracing::warn!(error = %e, "outbox relay error");
                    0
                }
            };
            if last_prune.elapsed() > Duration::from_secs(600) {
                last_prune = std::time::Instant::now();
                match prune_published(&self.pool, KEEP_PUBLISHED_HOURS).await {
                    Ok(n) if n > 0 => tracing::debug!(pruned = n, "pruned relayed outbox rows"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "outbox prune failed"),
                }
                if let Ok(pending) = pending_count(&self.pool).await {
                    metrics::gauge!("wireroom_outbox_pending")
                        .set(f64::from(u32::try_from(pending).unwrap_or(u32::MAX)));
                }
            }
            if relayed == 0 {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    () = tokio::time::sleep(self.idle) => {}
                }
            } else if cancel.is_cancelled() {
                break;
            }
        }
    }
}
