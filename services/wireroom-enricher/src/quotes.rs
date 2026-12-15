//! Quote fast path: raw items carrying a quote skip the item pipeline. They are written to the
//! `quotes` time series in batches (one transaction per batch, also advancing the latest quote per
//! symbol) and then published as live updates on `quotes.<kind>.<symbol>`. A raw message is
//! acknowledged only after its batch is stored.

use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use wireroom_bus::Bus;
use wireroom_core::Quote;
use wireroom_storage::quotes::insert_quotes;

type Job = (Quote, oneshot::Sender<Result<(), String>>);

/// Handle to the batch writer task.
#[derive(Clone)]
pub struct QuoteWriter {
    tx: mpsc::Sender<Job>,
}

impl QuoteWriter {
    /// Starts the writer: a batch is written when it reaches `batch` quotes or `interval` after
    /// its first quote. With a bus, stored quotes are published as live updates.
    pub fn spawn(
        pool: PgPool,
        bus: Option<Bus>,
        interval: Duration,
        batch: usize,
        cancel: CancellationToken,
    ) -> (Self, tokio::task::JoinHandle<()>) {
        let (tx, rx) = mpsc::channel(batch.max(1) * 4);
        let task = tokio::spawn(run(pool, bus, interval, batch.max(1), rx, cancel));
        (Self { tx }, task)
    }

    /// Queues a quote and waits until its batch is stored.
    pub async fn write(&self, quote: Quote) -> Result<(), String> {
        let (done, wait) = oneshot::channel();
        self.tx
            .send((quote, done))
            .await
            .map_err(|_| "quote writer stopped".to_owned())?;
        wait.await.map_err(|_| "quote writer stopped".to_owned())?
    }
}

async fn flush(pool: &PgPool, bus: Option<&Bus>, jobs: &mut Vec<Job>) {
    if jobs.is_empty() {
        return;
    }
    let quotes: Vec<Quote> = jobs.iter().map(|(q, _)| q.clone()).collect();
    let started = std::time::Instant::now();
    let result = insert_quotes(pool, &quotes).await;
    metrics::histogram!("wireroom_enricher_quote_batch_seconds")
        .record(started.elapsed().as_secs_f64());
    let outcome = match result {
        Ok(new) => {
            metrics::counter!("wireroom_enricher_quotes_total").increment(new);
            if let Some(bus) = bus
                && let Err(e) = bus.publish_quotes(&quotes).await
            {
                // Stored; live delivery is best effort (clients re-read /v1/quotes).
                tracing::warn!(error = %e, "cannot publish quote updates");
            }
            Ok(())
        }
        Err(e) => Err(format!("storage: {e}")),
    };
    for (_, done) in jobs.drain(..) {
        let _ = done.send(outcome.clone());
    }
}

async fn run(
    pool: PgPool,
    bus: Option<Bus>,
    interval: Duration,
    batch: usize,
    mut rx: mpsc::Receiver<Job>,
    cancel: CancellationToken,
) {
    let mut jobs: Vec<Job> = Vec::with_capacity(batch);
    loop {
        let first = tokio::select! {
            () = cancel.cancelled() => break,
            job = rx.recv() => match job {
                Some(job) => job,
                None => break,
            },
        };
        jobs.push(first);
        let deadline = tokio::time::Instant::now() + interval;
        while jobs.len() < batch {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(job)) => jobs.push(job),
                Ok(None) | Err(_) => break,
            }
        }
        flush(&pool, bus.as_ref(), &mut jobs).await;
    }
    // Drain what is queued so no waiting delivery is left without an answer.
    while let Ok(job) = rx.try_recv() {
        jobs.push(job);
    }
    flush(&pool, bus.as_ref(), &mut jobs).await;
}
