//! Real-time delivery: WebSocket (`/v1/ws`) and SSE (`/v1/stream`).

pub(crate) mod hub;
pub(crate) mod queue;
pub(crate) mod sse;
pub(crate) mod subjects;
pub(crate) mod ws;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use ulid::Ulid;
use wireroom_core::Taxonomy;
use wireroom_filter::{FilterLimits, ValidFilter};
use wireroom_storage::query::items_since;

use self::hub::{ConnId, Hub};
use self::queue::Out;

/// Everything real-time handlers need.
pub(crate) struct Realtime {
    pub(crate) hub: Arc<Hub>,
    pub(crate) pool: PgPool,
    pub(crate) taxonomy: Arc<Taxonomy>,
    /// Layer filters for the `layer` field.
    pub(crate) layers: Arc<crate::api::layers::Layers>,
    pub(crate) filter_limits: FilterLimits,
    pub(crate) max_query_string_bytes: usize,
    pub(crate) shutdown: CancellationToken,
}

/// Outcome of a catch-up replay.
pub(crate) struct CatchUp {
    pub(crate) count: usize,
    pub(crate) truncated: bool,
    pub(crate) released: usize,
}

/// Errors that end a catch-up.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CatchUpError {
    #[error("`since` must be a ULID item id")]
    BadSince,
    #[error("`since` is older than the catch-up window ({0}s)")]
    TooOld(u64),
    #[error("catch-up failed: {0}")]
    Storage(String),
}

impl Realtime {
    /// Validates `since`.
    pub(crate) fn parse_since(&self, since: &str) -> Result<Ulid, CatchUpError> {
        let id = Ulid::from_string(since.trim()).map_err(|_| CatchUpError::BadSince)?;
        let max_age = self.hub.config.catchup_max_age.get();
        let created = id.datetime();
        let age = std::time::SystemTime::now()
            .duration_since(created)
            .unwrap_or(Duration::ZERO);
        if age > max_age {
            return Err(CatchUpError::TooOld(max_age.as_secs()));
        }
        Ok(id)
    }

    /// Replays items after `since` for a subscription registered in buffering mode, then
    /// switches it to live: wait until the bus subscription is active, query history, queue it,
    /// release buffered live items that were not part of history.
    pub(crate) async fn catch_up(
        &self,
        conn: ConnId,
        sub: &str,
        filter: &ValidFilter,
        since: Ulid,
        generation: u64,
        queue: &queue::OutQueue,
    ) -> Result<CatchUp, CatchUpError> {
        if !self
            .hub
            .wait_applied(generation, Duration::from_secs(5))
            .await
        {
            tracing::warn!("bus subscription not confirmed within 5s; catching up anyway");
        }
        let limit = i64::from(self.hub.config.catchup_limit);
        let (items, truncated) = items_since(&self.pool, filter, since, limit)
            .await
            .map_err(|e| CatchUpError::Storage(e.to_string()))?;
        let sub_id: Arc<str> = Arc::from(sub);
        let mut sent = HashSet::with_capacity(items.len());
        for item in &items {
            let jsonv = serde_json::to_string(item).unwrap_or_default();
            sent.insert(item.id);
            queue.push(Out::Item {
                subs: vec![Arc::clone(&sub_id)],
                id: item.id,
                json: Arc::from(jsonv),
            });
        }
        let released = self.hub.finish_catchup(conn, sub, sent);
        Ok(CatchUp {
            count: items.len(),
            truncated,
            released,
        })
    }

    /// Periodically publishes a compact health summary on the `system` channel.
    pub(crate) async fn run_system_channel(
        self: Arc<Self>,
        readiness: wireroom_telemetry::Readiness,
    ) {
        let mut tick = tokio::time::interval(self.hub.config.system_interval.get());
        loop {
            tokio::select! {
                () = self.shutdown.cancelled() => return,
                _ = tick.tick() => {}
            }
            let report = readiness.evaluate().await;
            let counts = wireroom_storage::query::pipeline_counts(&self.pool)
                .await
                .ok();
            let frame = json!({
                "v": 1,
                "op": "system",
                "data": {
                    "status": if report.is_ready() { "ok" } else { "degraded" },
                    "checks": report.checks.iter().map(|c| json!({ "name": c.name, "ok": c.ok })).collect::<Vec<_>>(),
                    "items_total": counts.map(|(c, _)| c.items_total),
                    "items_last_hour": counts.map(|(c, _)| c.items_last_hour),
                    "outbox_unpublished": counts.map(|(c, _)| c.outbox_unpublished),
                }
            });
            self.hub
                .broadcast_channel("system", &Arc::from(frame.to_string()));
        }
    }
}
