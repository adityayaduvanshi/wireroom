//! Raw-item consumer.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use wireroom_bus::{Bus, RawDelivery, item_subject};
use wireroom_config::EnricherConfig;
use wireroom_core::RawItem;
use wireroom_enrich::Pipeline;
use wireroom_storage::clusters::ClusterParams;
use wireroom_storage::items::{OutboxMessage, UpsertOutcome, upsert_item_clustered};

/// What happened to one raw item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handled {
    /// Stored (or confirmed unchanged).
    Stored(UpsertOutcome),
    /// Permanently rejected (bad payload or failed critical stage).
    Rejected(String),
    /// Transient failure; retry later.
    Retry(String),
}

/// Pipeline time budget per item; enrichment is CPU-bound and normally takes milliseconds.
const ENRICH_TIMEOUT: Duration = Duration::from_secs(30);

/// Enriches and stores raw items.
pub struct EnricherWorker {
    pool: PgPool,
    pipeline: Arc<Pipeline>,
    config: EnricherConfig,
    quotes: Option<crate::quotes::QuoteWriter>,
}

impl EnricherWorker {
    /// Creates a worker.
    pub fn new(pool: PgPool, pipeline: Arc<Pipeline>, config: EnricherConfig) -> Self {
        Self {
            pool,
            pipeline,
            config,
            quotes: None,
        }
    }

    /// Sends quotes through a batch writer (otherwise each quote is written on its own).
    #[must_use]
    pub fn with_quote_writer(mut self, writer: crate::quotes::QuoteWriter) -> Self {
        self.quotes = Some(writer);
        self
    }

    /// The quote fast path.
    async fn handle_quote(&self, quote: wireroom_core::Quote) -> Handled {
        if let Err(e) = quote.validate() {
            return Handled::Rejected(format!("invalid quote: {e}"));
        }
        let result = match &self.quotes {
            Some(writer) => writer.write(quote).await,
            None => wireroom_storage::quotes::insert_quotes(&self.pool, &[quote])
                .await
                .map(|_| ())
                .map_err(|e| format!("storage: {e}")),
        };
        match result {
            Ok(()) => Handled::Stored(UpsertOutcome::Inserted),
            Err(e) => Handled::Retry(e),
        }
    }

    /// Processes one decoded raw item (no bus involved; used by tests and the consumer).
    pub async fn handle(&self, mut raw: RawItem) -> Handled {
        if let Some(quote) = raw.quote.take() {
            return self.handle_quote(quote).await;
        }
        let source = raw.source.reference.id.to_string();
        let pipeline = Arc::clone(&self.pipeline);
        let enriched = tokio::time::timeout(
            ENRICH_TIMEOUT,
            tokio::task::spawn_blocking(move || pipeline.run(raw, OffsetDateTime::now_utc())),
        )
        .await;
        let enriched = match enriched {
            Err(_) => return Handled::Retry("enrichment timed out".into()),
            Ok(Err(join)) => return Handled::Retry(format!("enrichment task failed: {join}")),
            Ok(Ok(Err(e))) => return Handled::Rejected(e.to_string()),
            Ok(Ok(Ok(enriched))) => enriched,
        };
        let outbox = OutboxMessage {
            subject: item_subject(&enriched.item),
        };
        let clustering = ClusterParams::from_config(&self.config);
        match upsert_item_clustered(
            &self.pool,
            enriched.item,
            &enriched.keys,
            &enriched.terms,
            &outbox,
            Some(&clustering),
        )
        .await
        {
            Ok((outcome, _)) => {
                metrics::counter!("wireroom_enricher_items_total", "outcome" => outcome.as_str(), "source" => source).increment(1);
                Handled::Stored(outcome)
            }
            Err(e) => Handled::Retry(format!("storage: {e}")),
        }
    }

    async fn settle(&self, bus: &Bus, delivery: RawDelivery) {
        let handled = match delivery.decode() {
            Ok(raw) => self.handle(raw).await,
            Err(e) => Handled::Rejected(format!("undecodable payload: {e}")),
        };
        let result = match &handled {
            Handled::Stored(_) => delivery.ack().await,
            Handled::Retry(reason) if !delivery.is_last_attempt() => {
                tracing::warn!(subject = delivery.subject(), attempt = delivery.delivered, %reason, "will retry");
                delivery.retry(self.config.retry_delay.get()).await
            }
            Handled::Retry(reason) | Handled::Rejected(reason) => {
                metrics::counter!("wireroom_enricher_dead_letters_total").increment(1);
                tracing::warn!(subject = delivery.subject(), %reason, "dead-lettering raw item");
                match bus
                    .dead_letter(delivery.subject(), delivery.payload(), reason)
                    .await
                {
                    Ok(()) => delivery.terminate().await,
                    // Keep it in RAW; it is redelivered after ack_wait and dead-lettered then.
                    Err(e) => Err(e),
                }
            }
        };
        if let Err(e) = result {
            tracing::warn!(error = %e, "cannot settle delivery");
        }
    }

    /// Consumes the RAW stream until `cancel`, processing up to `concurrency` items at once.
    pub async fn run(
        self: Arc<Self>,
        bus: Bus,
        cancel: CancellationToken,
    ) -> Result<(), wireroom_bus::BusError> {
        let mut consumer = bus
            .raw_consumer(
                &self.config.consumer,
                self.config.max_deliver,
                self.config.ack_wait.get(),
            )
            .await?;
        let permits = Arc::new(Semaphore::new(
            usize::try_from(self.config.concurrency).unwrap_or(1).max(1),
        ));
        let mut tasks = JoinSet::new();
        tracing::info!(consumer = %self.config.consumer, "consuming raw items");
        loop {
            let Ok(permit) = Arc::clone(&permits).acquire_owned().await else {
                break;
            };
            let next = tokio::select! {
                () = cancel.cancelled() => break,
                next = consumer.next() => next,
            };
            while tasks.try_join_next().is_some() {}
            match next {
                None => {
                    tracing::warn!("raw subscription ended");
                    break;
                }
                Some(Err(e)) => {
                    tracing::warn!(error = %e, "consume error");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                Some(Ok(delivery)) => {
                    let this = Arc::clone(&self);
                    let bus = bus.clone();
                    tasks.spawn(async move {
                        this.settle(&bus, delivery).await;
                        drop(permit);
                    });
                }
            }
        }
        while tasks.join_next().await.is_some() {}
        Ok(())
    }
}
