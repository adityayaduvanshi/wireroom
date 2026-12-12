//! `wireroom-enricher` library: the raw-item consumer and the outbox relay.
//!
//! Flow per raw item: decode → [`wireroom_enrich::Pipeline`] → idempotent upsert into Postgres
//! together with an outbox row (one transaction) → ack. The relay publishes outbox rows to the
//! NATS `ITEMS` stream and the indexer applies them to search, so the database, the bus and
//! the search index never drift.

pub mod indexer;
pub mod relay;
pub mod worker;

pub use indexer::SearchIndexer;
pub use relay::OutboxRelay;
pub use worker::{EnricherWorker, Handled};
