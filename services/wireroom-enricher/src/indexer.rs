//! Search indexer: applies committed outbox rows to the search index.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use wireroom_core::Item;
use wireroom_search::SearchIndex;
use wireroom_storage::outbox::claim_unindexed;

/// Indexes outbox rows into search. Safe on every enricher replica (`FOR UPDATE SKIP LOCKED`).
pub struct SearchIndexer {
    pool: PgPool,
    index: Arc<dyn SearchIndex>,
    batch: i64,
    idle: Duration,
}

impl SearchIndexer {
    /// Creates an indexer.
    pub fn new(pool: PgPool, index: Arc<dyn SearchIndex>, batch: u32, idle: Duration) -> Self {
        Self {
            pool,
            index,
            batch: i64::from(batch),
            idle,
        }
    }

    /// Indexes one batch; returns how many rows were handled.
    pub async fn index_once(&self) -> Result<usize, wireroom_storage::StorageError> {
        let batch = claim_unindexed(&self.pool, self.batch).await?;
        if batch.rows.is_empty() {
            return Ok(0);
        }
        // Several rows may describe the same item (updates); the newest row wins.
        let mut latest: HashMap<String, Item> = HashMap::new();
        let mut bad = 0usize;
        for row in &batch.rows {
            match serde_json::from_value::<Item>(row.payload.clone()) {
                Ok(item) => {
                    latest.insert(item.id.to_string(), item);
                }
                Err(e) => {
                    bad += 1;
                    tracing::warn!(outbox_id = row.id, error = %e, "unreadable outbox payload; skipping");
                }
            }
        }
        let items: Vec<Item> = latest.into_values().collect();
        let count = batch.rows.len();
        match self.index.upsert(&items).await {
            Ok(()) => {
                batch.complete().await?;
                metrics::counter!("wireroom_search_indexed_total").increment(items.len() as u64);
                if bad > 0 {
                    metrics::counter!("wireroom_search_index_skipped_total").increment(bad as u64);
                }
                Ok(count)
            }
            Err(e) => {
                metrics::counter!("wireroom_search_index_errors_total").increment(1);
                tracing::warn!(error = %e, rows = count, "search indexing failed; will retry");
                batch.fail(&e.to_string()).await?;
                Ok(0)
            }
        }
    }

    /// Indexes until `cancel`; sleeps `idle` when nothing is pending or after an error.
    pub async fn run(self, cancel: CancellationToken) {
        loop {
            let handled = match self.index_once().await {
                Ok(n) => n,
                Err(e) => {
                    tracing::warn!(error = %e, "search indexer error");
                    0
                }
            };
            if handled == 0 {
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
