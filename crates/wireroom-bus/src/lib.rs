//! NATS JetStream message bus for Wireroom.
//!
//! Streams (configured in `nats.streams`):
//!
//! | Stream | Subjects | Producer → consumer |
//! |---|---|---|
//! | `RAW` | `raw.<source>` | ingest → enricher (durable pull consumer, queue semantics) |
//! | `ITEMS` | `items.<type>.<continent>.<country>.<category>` | enricher outbox relay → gateways |
//! | `DLQ` | `dlq.<original subject>` | messages that failed `max_deliver` times |
//!
//! Every publish carries a `Nats-Msg-Id`, so retries inside the stream's duplicate window are
//! dropped by the server.

pub mod subjects;

use std::time::Duration;

use async_nats::HeaderMap;
use async_nats::jetstream::{self, consumer, stream};
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use sha2::{Digest, Sha256};
use wireroom_config::{NatsConfig, StreamConfig, StreamsConfig};
use wireroom_core::RawItem;
use wireroom_telemetry::ReadinessCheck;

pub use subjects::{item_subject, raw_subject};

/// Header naming why a message was dead-lettered.
pub const DLQ_REASON_HEADER: &str = "Wireroom-Dlq-Reason";
/// Header with the subject a dead letter was originally published on.
pub const DLQ_ORIGIN_HEADER: &str = "Wireroom-Dlq-Origin";

/// Bus operation failed.
#[derive(Debug, thiserror::Error)]
pub enum BusError {
    /// Could not connect.
    #[error("cannot connect to NATS: {0}")]
    Connect(String),
    /// Stream or consumer management failed.
    #[error("JetStream setup failed: {0}")]
    Setup(String),
    /// Publish or acknowledgement failed.
    #[error("publish failed: {0}")]
    Publish(String),
    /// Consuming failed.
    #[error("consume failed: {0}")]
    Consume(String),
    /// Payload could not be encoded.
    #[error("cannot encode message: {0}")]
    Encode(#[from] serde_json::Error),
}

/// Result of a publish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Published {
    /// The server already had a message with this `Nats-Msg-Id` in its duplicate window.
    pub duplicate: bool,
}

/// Something that accepts raw items (the bus, or a test double).
#[async_trait]
pub trait RawSink: Send + Sync {
    /// Publishes one raw item.
    async fn publish_raw(&self, item: &RawItem) -> Result<Published, BusError>;
}

/// Something that accepts enriched items.
#[async_trait]
pub trait ItemSink: Send + Sync {
    /// Publishes an encoded item on `subject` with an idempotency key.
    async fn publish_item(
        &self,
        subject: &str,
        msg_id: &str,
        payload: Bytes,
    ) -> Result<Published, BusError>;
}

/// Hex SHA-256 of a string; used for message ids.
pub fn message_id(identity: &str) -> String {
    hex::encode(Sha256::digest(identity.as_bytes()))
}

/// Connected JetStream bus.
#[derive(Clone)]
pub struct Bus {
    client: async_nats::Client,
    js: jetstream::Context,
    streams: StreamsConfig,
}

fn stream_config(cfg: &StreamConfig, subjects: Vec<String>) -> stream::Config {
    stream::Config {
        name: cfg.name.clone(),
        subjects,
        max_age: cfg.max_age.get(),
        duplicate_window: cfg.duplicate_window.get(),
        max_bytes: cfg.max_bytes,
        storage: stream::StorageType::File,
        retention: stream::RetentionPolicy::Limits,
        discard: stream::DiscardPolicy::Old,
        ..stream::Config::default()
    }
}

impl Bus {
    /// Connects to NATS.
    pub async fn connect(config: &NatsConfig, client_name: &str) -> Result<Self, BusError> {
        let client = async_nats::ConnectOptions::new()
            .name(client_name)
            .connection_timeout(Duration::from_secs(5))
            .connect(config.url.as_str())
            .await
            .map_err(|e| BusError::Connect(e.to_string()))?;
        let js = jetstream::new(client.clone());
        Ok(Self {
            client,
            js,
            streams: config.streams.clone(),
        })
    }

    /// The underlying client (for readiness checks).
    pub fn client(&self) -> &async_nats::Client {
        &self.client
    }

    /// Publishes stored quotes as live updates (core NATS; at most once, fire and forget).
    pub async fn publish_quotes(&self, quotes: &[wireroom_core::Quote]) -> Result<(), BusError> {
        for quote in quotes {
            let payload = Bytes::from(serde_json::to_vec(quote)?);
            self.client
                .publish(subjects::quote_subject(quote), payload)
                .await
                .map_err(|e| BusError::Publish(e.to_string()))?;
        }
        metrics::counter!("wireroom_bus_quotes_published_total").increment(quotes.len() as u64);
        Ok(())
    }

    /// Creates the streams, or updates their limits if they exist. Idempotent.
    pub async fn ensure_streams(&self) -> Result<(), BusError> {
        let configs = [
            stream_config(
                &self.streams.raw,
                vec![format!("{}.>", subjects::RAW_PREFIX)],
            ),
            stream_config(
                &self.streams.items,
                vec![format!("{}.>", subjects::ITEMS_PREFIX)],
            ),
            stream_config(
                &self.streams.dlq,
                vec![format!("{}.>", subjects::DLQ_PREFIX)],
            ),
        ];
        for config in configs {
            let name = config.name.clone();
            self.js
                .create_or_update_stream(config)
                .await
                .map_err(|e| BusError::Setup(format!("stream {name}: {e}")))?;
        }
        tracing::info!("JetStream streams ready");
        Ok(())
    }

    async fn publish(
        &self,
        subject: String,
        msg_id: &str,
        payload: Bytes,
        extra: HeaderMap,
    ) -> Result<Published, BusError> {
        let mut headers = extra;
        headers.insert(async_nats::header::NATS_MESSAGE_ID, msg_id);
        let ack = self
            .js
            .publish_with_headers(subject, headers, payload)
            .await
            .map_err(|e| BusError::Publish(e.to_string()))?
            .await
            .map_err(|e| BusError::Publish(e.to_string()))?;
        Ok(Published {
            duplicate: ack.duplicate,
        })
    }

    /// Opens (creating if needed) the durable pull consumer on the RAW stream. All replicas using
    /// the same `name` share the work.
    pub async fn raw_consumer(
        &self,
        name: &str,
        max_deliver: i64,
        ack_wait: Duration,
    ) -> Result<RawConsumer, BusError> {
        let stream = self
            .js
            .get_stream(&self.streams.raw.name)
            .await
            .map_err(|e| BusError::Setup(e.to_string()))?;
        let consumer: consumer::PullConsumer = stream
            .get_or_create_consumer(
                name,
                consumer::pull::Config {
                    durable_name: Some(name.to_owned()),
                    ack_policy: consumer::AckPolicy::Explicit,
                    max_deliver,
                    ack_wait,
                    filter_subject: format!("{}.>", subjects::RAW_PREFIX),
                    ..consumer::pull::Config::default()
                },
            )
            .await
            .map_err(|e| BusError::Setup(format!("consumer {name}: {e}")))?;
        let messages = consumer
            .messages()
            .await
            .map_err(|e| BusError::Consume(e.to_string()))?;
        Ok(RawConsumer {
            messages,
            max_deliver,
        })
    }

    /// Moves a message to the dead-letter stream.
    pub async fn dead_letter(
        &self,
        origin_subject: &str,
        payload: Bytes,
        reason: &str,
    ) -> Result<(), BusError> {
        let mut headers = HeaderMap::new();
        headers.insert(
            DLQ_REASON_HEADER,
            reason.replace(['\r', '\n'], " ").as_str(),
        );
        headers.insert(DLQ_ORIGIN_HEADER, origin_subject);
        let id = message_id(&format!(
            "dlq|{origin_subject}|{}",
            hex::encode(Sha256::digest(&payload))
        ));
        self.publish(
            format!("{}.{origin_subject}", subjects::DLQ_PREFIX),
            &id,
            payload,
            headers,
        )
        .await?;
        metrics::counter!("wireroom_bus_dead_letters_total").increment(1);
        Ok(())
    }
}

#[async_trait]
impl RawSink for Bus {
    async fn publish_raw(&self, item: &RawItem) -> Result<Published, BusError> {
        let payload = Bytes::from(serde_json::to_vec(item)?);
        let subject = raw_subject(&item.source.reference.id);
        let published = self
            .publish(
                subject,
                &message_id(&item.identity()),
                payload,
                HeaderMap::new(),
            )
            .await?;
        metrics::counter!("wireroom_bus_published_total", "stream" => "raw", "duplicate" => published.duplicate.to_string())
            .increment(1);
        Ok(published)
    }
}

#[async_trait]
impl ItemSink for Bus {
    async fn publish_item(
        &self,
        subject: &str,
        msg_id: &str,
        payload: Bytes,
    ) -> Result<Published, BusError> {
        let published = self
            .publish(subject.to_owned(), msg_id, payload, HeaderMap::new())
            .await?;
        metrics::counter!("wireroom_bus_published_total", "stream" => "items", "duplicate" => published.duplicate.to_string())
            .increment(1);
        Ok(published)
    }
}

/// Pull subscription on the RAW stream.
pub struct RawConsumer {
    messages: consumer::pull::Stream,
    max_deliver: i64,
}

impl RawConsumer {
    /// Waits for the next delivery. `None` when the subscription ends.
    pub async fn next(&mut self) -> Option<Result<RawDelivery, BusError>> {
        let next = self.messages.next().await?;
        Some(
            next.map_err(|e| BusError::Consume(e.to_string()))
                .map(|message| {
                    let delivered = message.info().map_or(1, |i| i.delivered);
                    RawDelivery {
                        message,
                        delivered,
                        max_deliver: self.max_deliver,
                    }
                }),
        )
    }
}

/// One delivery of a raw message; must be acknowledged, retried or dead-lettered.
pub struct RawDelivery {
    message: jetstream::Message,
    /// How many times this message has been delivered (1 on first delivery).
    pub delivered: i64,
    max_deliver: i64,
}

impl RawDelivery {
    /// Subject the message was published on.
    pub fn subject(&self) -> &str {
        self.message.subject.as_str()
    }

    /// Raw payload.
    pub fn payload(&self) -> Bytes {
        self.message.payload.clone()
    }

    /// Decodes the raw item.
    pub fn decode(&self) -> Result<RawItem, serde_json::Error> {
        serde_json::from_slice(&self.message.payload)
    }

    /// Whether this is the last delivery attempt.
    pub fn is_last_attempt(&self) -> bool {
        self.delivered >= self.max_deliver
    }

    /// Marks the message as processed.
    pub async fn ack(&self) -> Result<(), BusError> {
        self.message
            .ack()
            .await
            .map_err(|e| BusError::Consume(e.to_string()))
    }

    /// Requests redelivery after `delay`.
    pub async fn retry(&self, delay: Duration) -> Result<(), BusError> {
        self.message
            .ack_with(jetstream::AckKind::Nak(Some(delay)))
            .await
            .map_err(|e| BusError::Consume(e.to_string()))
    }

    /// Stops redelivery (after the message was dead-lettered).
    pub async fn terminate(&self) -> Result<(), BusError> {
        self.message
            .ack_with(jetstream::AckKind::Term)
            .await
            .map_err(|e| BusError::Consume(e.to_string()))
    }
}

/// `/readyz` check: the NATS connection is up.
pub struct NatsReadiness {
    client: async_nats::Client,
}

impl NatsReadiness {
    /// Wraps a client.
    pub fn new(client: async_nats::Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl ReadinessCheck for NatsReadiness {
    fn name(&self) -> &'static str {
        "nats"
    }

    async fn check(&self) -> Result<(), String> {
        match self.client.connection_state() {
            async_nats::connection::State::Connected => Ok(()),
            other => Err(format!("connection state: {other:?}")),
        }
    }
}
