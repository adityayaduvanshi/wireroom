//! Stream supervisor: runs every enabled stream source (WebSocket feeds) on exactly one ingest
//! replica. A replica takes a source's lease in `source_state`, renews it while the stream runs
//! and stops the stream if the lease is lost; another replica takes over when a lease expires.
//! Items from the stream are published to the bus as they arrive.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use wireroom_bus::RawSink;
use wireroom_sources::{FetchContext, SourceKind};
use wireroom_storage::sources::{claim_stream, end_stream, renew_stream};

use crate::scheduler::RegistryHandle;

/// How often unowned streams are looked for, and leases renewed (a third of the lease).
const TICK: Duration = Duration::from_secs(15);
/// Lease of a running stream.
const LEASE: Duration = Duration::from_secs(45);
/// Pause after a stream ended before this replica tries it again.
const RESTART_AFTER: Duration = Duration::from_secs(30);

/// Runs stream sources.
pub struct StreamSupervisor {
    pool: PgPool,
    registry: RegistryHandle,
    fetch: Arc<FetchContext>,
    sink: Arc<dyn RawSink>,
    owner: String,
}

struct Running {
    cancel: CancellationToken,
    done: tokio::task::JoinHandle<()>,
}

impl StreamSupervisor {
    /// Creates a supervisor; `owner` identifies this replica in leases.
    pub fn new(
        pool: PgPool,
        registry: RegistryHandle,
        fetch: Arc<FetchContext>,
        sink: Arc<dyn RawSink>,
        owner: String,
    ) -> Self {
        Self {
            pool,
            registry,
            fetch,
            sink,
            owner,
        }
    }

    fn stream_ids(&self) -> Vec<String> {
        self.registry.read().map_or_else(
            |_| Vec::new(),
            |r| {
                r.iter()
                    .filter(|s| s.source.kind() == SourceKind::Stream && s.definition.enabled)
                    .map(|s| s.definition.id.to_string())
                    .collect()
            },
        )
    }

    /// Supervises until `cancel`, then stops every stream and releases its lease.
    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        let mut running: HashMap<String, Running> = HashMap::new();
        let mut cooldown: HashMap<String, tokio::time::Instant> = HashMap::new();
        let mut tick = tokio::time::interval(TICK);
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                _ = tick.tick() => {}
            }
            running.retain(|id, r| {
                if r.done.is_finished() {
                    cooldown.insert(id.clone(), tokio::time::Instant::now() + RESTART_AFTER);
                    false
                } else {
                    true
                }
            });
            let wanted = self.stream_ids();
            // Sources removed or disabled by a config reload.
            for (id, r) in running.iter().filter(|(id, _)| !wanted.contains(id)) {
                tracing::info!(source = %id, "stream no longer configured; stopping");
                r.cancel.cancel();
            }
            for id in wanted {
                if running.contains_key(&id)
                    || cooldown
                        .get(&id)
                        .is_some_and(|t| *t > tokio::time::Instant::now())
                {
                    continue;
                }
                match claim_stream(&self.pool, &id, &self.owner, LEASE).await {
                    Ok(true) => {
                        let token = cancel.child_token();
                        let done =
                            tokio::spawn(Arc::clone(&self).run_one(id.clone(), token.clone()));
                        running.insert(
                            id,
                            Running {
                                cancel: token,
                                done,
                            },
                        );
                    }
                    Ok(false) => {}
                    Err(e) => tracing::warn!(source = %id, error = %e, "cannot claim stream"),
                }
            }
            metrics::gauge!("wireroom_ingest_streams_running")
                .set(f64::from(u32::try_from(running.len()).unwrap_or(u32::MAX)));
        }
        for r in running.values() {
            r.cancel.cancel();
        }
        for (_, r) in running {
            let _ = r.done.await;
        }
    }

    /// Runs one stream until it ends, the lease is lost or `cancel` fires.
    async fn run_one(self: Arc<Self>, id: String, cancel: CancellationToken) {
        let source = self
            .registry
            .read()
            .ok()
            .and_then(|r| r.get(&id).map(|s| Arc::clone(&s.source)));
        let Some(source) = source else {
            let _ = end_stream(&self.pool, &id, &self.owner, None).await;
            return;
        };
        tracing::info!(source = %id, "stream started");
        let (tx, mut rx) = mpsc::channel(1024);
        let stream = {
            let fetch = Arc::clone(&self.fetch);
            let cancel = cancel.clone();
            tokio::spawn(async move { source.stream(&fetch, tx, cancel).await })
        };
        let mut renew = tokio::time::interval(TICK);
        renew.tick().await;
        let mut published: u32 = 0;
        let mut failure: Option<(String, String)> = None;
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                item = rx.recv() => match item {
                    Some(raw) => match self.sink.publish_raw(&raw).await {
                        Ok(p) if !p.duplicate => published = published.saturating_add(1),
                        Ok(_) => {}
                        Err(e) => tracing::warn!(source = %id, error = %e, "cannot publish stream item"),
                    },
                    // The stream task ended (its error, if any, is read below).
                    None => break,
                },
                _ = renew.tick() => {
                    match renew_stream(&self.pool, &id, &self.owner, LEASE, published).await {
                        Ok(true) => {
                            metrics::counter!("wireroom_ingest_items_total", "source" => id.clone())
                                .increment(u64::from(published));
                            published = 0;
                        }
                        Ok(false) => {
                            tracing::warn!(source = %id, "stream lease lost; stopping");
                            break;
                        }
                        Err(e) => tracing::warn!(source = %id, error = %e, "cannot renew stream lease"),
                    }
                }
            }
        }
        cancel.cancel();
        match stream.await {
            Ok(Err(e)) => {
                tracing::warn!(source = %id, error = %e, "stream failed");
                failure = Some((e.kind.as_str().to_owned(), e.message));
            }
            Err(e) => failure = Some(("other".to_owned(), format!("stream task: {e}"))),
            Ok(Ok(())) => {}
        }
        let failure_ref = failure.as_ref().map(|(k, m)| (k.as_str(), m.as_str()));
        if let Err(e) = end_stream(&self.pool, &id, &self.owner, failure_ref).await {
            tracing::warn!(source = %id, error = %e, "cannot release stream lease");
        }
        tracing::info!(source = %id, "stream stopped");
    }
}
