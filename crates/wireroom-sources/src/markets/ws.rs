//! Shared WebSocket loop of the streaming market adapters: connect, send the subscription,
//! read frames until cancelled, and on any failure reconnect with exponential backoff and jitter.
//! A connection silent for longer than `idle` is considered dead (heartbeat). Each source turns
//! frames into quotes; this loop throttles them to at most one per symbol per `throttle`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use time::OffsetDateTime;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use url::Url;
use wireroom_core::{Quote, SourceId, SourceSnapshot};

use super::quote_raw;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::RawItemSink;

/// Reconnect delays: 1 s doubling to 60 s, ±25% jitter; reset after a connection lasted a minute.
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const STABLE_AFTER: Duration = Duration::from_secs(60);

/// A streaming protocol.
pub(crate) trait Protocol: Send + Sync {
    /// Text frames to send after connecting (subscriptions).
    fn hello(&self) -> Vec<String>;
    /// Quotes in one text frame (possibly none: acks, heartbeats).
    fn parse(&self, text: &str) -> Result<Vec<Quote>, SourceError>;
}

/// Settings of one stream.
pub(crate) struct StreamConfig<'a> {
    pub id: &'a SourceId,
    pub url: &'a Url,
    pub snapshot: &'a SourceSnapshot,
    pub idle: Duration,
    pub throttle: Duration,
}

fn jittered(d: Duration) -> Duration {
    d.mul_f64(0.75 + rand::random::<f64>() * 0.5)
}

/// Runs until `cancel`. Returns an error only for problems a reconnect cannot fix (bad URL,
/// domain not allowed, closed output channel).
pub(crate) async fn run(
    ctx: &FetchContext,
    cfg: &StreamConfig<'_>,
    protocol: &dyn Protocol,
    tx: RawItemSink,
    cancel: CancellationToken,
) -> Result<(), SourceError> {
    ctx.check_domain(cfg.url)?;
    let mut backoff = BACKOFF_MIN;
    let mut last_sent: HashMap<String, Instant> = HashMap::new();
    loop {
        let started = Instant::now();
        let outcome = tokio::select! {
            () = cancel.cancelled() => return Ok(()),
            outcome = session(cfg, protocol, &tx, &mut last_sent, &cancel) => outcome,
        };
        match outcome {
            Ok(()) => return Ok(()),
            Err(e) if e.kind == ErrorKind::Other && e.message == "output closed" => return Err(e),
            Err(e) => {
                metrics::counter!("wireroom_ingest_stream_reconnects_total", "source" => cfg.id.to_string())
                    .increment(1);
                if started.elapsed() >= STABLE_AFTER {
                    backoff = BACKOFF_MIN;
                }
                let wait = jittered(backoff);
                tracing::warn!(source = %cfg.id, error = %e, retry_in_ms = wait.as_millis(), "stream disconnected");
                backoff = (backoff * 2).min(BACKOFF_MAX);
                tokio::select! {
                    () = cancel.cancelled() => return Ok(()),
                    () = tokio::time::sleep(wait) => {}
                }
            }
        }
    }
}

/// One connection: returns `Ok` only when cancelled.
async fn session(
    cfg: &StreamConfig<'_>,
    protocol: &dyn Protocol,
    tx: &RawItemSink,
    last_sent: &mut HashMap<String, Instant>,
    cancel: &CancellationToken,
) -> Result<(), SourceError> {
    let connect = tokio_tungstenite::connect_async(cfg.url.as_str());
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(20), connect)
        .await
        .map_err(|_| SourceError::new(ErrorKind::Timeout, "WebSocket connect timed out"))?
        .map_err(|e| SourceError::new(ErrorKind::Connect, format!("WebSocket connect: {e}")))?;
    for frame in protocol.hello() {
        socket
            .send(Message::text(frame))
            .await
            .map_err(|e| SourceError::new(ErrorKind::Connect, format!("WebSocket send: {e}")))?;
    }
    tracing::info!(source = %cfg.id, "stream connected");
    loop {
        let next = tokio::select! {
            () = cancel.cancelled() => {
                let _ = socket.close(None).await;
                return Ok(());
            }
            next = tokio::time::timeout(cfg.idle, socket.next()) => next,
        };
        let message = match next {
            Err(_) => return Err(SourceError::new(ErrorKind::Timeout, "stream idle")),
            Ok(None) => return Err(SourceError::new(ErrorKind::Connect, "stream closed")),
            Ok(Some(Err(e))) => {
                return Err(SourceError::new(ErrorKind::Connect, format!("stream: {e}")));
            }
            Ok(Some(Ok(m))) => m,
        };
        let text = match message {
            Message::Text(t) => t,
            Message::Close(frame) => {
                return Err(SourceError::new(
                    ErrorKind::Connect,
                    format!("server closed the stream: {frame:?}"),
                ));
            }
            // Pings are answered by tungstenite; binary frames are not used by these feeds.
            _ => continue,
        };
        let quotes = match protocol.parse(text.as_str()) {
            Ok(q) => q,
            Err(e) => {
                tracing::debug!(source = %cfg.id, error = %e, "unparseable frame");
                continue;
            }
        };
        let now = Instant::now();
        for quote in quotes {
            let symbol = quote.market.symbol.to_string();
            if last_sent
                .get(&symbol)
                .is_some_and(|t| now.duration_since(*t) < cfg.throttle)
            {
                continue;
            }
            if quote.validate().is_err() {
                continue;
            }
            last_sent.insert(symbol, now);
            let raw = quote_raw(quote, cfg.snapshot, OffsetDateTime::now_utc());
            if tx.send(raw).await.is_err() {
                return Err(SourceError::new(ErrorKind::Other, "output closed"));
            }
        }
    }
}
