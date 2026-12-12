//! `wireroom-enricher` library: the raw-item consumer and the outbox relay.
//!
//! Flow per raw item: decode → [`wireroom_enrich::Pipeline`] → idempotent upsert into Postgres
//! together with an outbox row (one transaction) → ack. The relay publishes outbox rows to the
//! NATS `ITEMS` stream, so the database and the bus never drift.

pub mod relay;
pub mod worker;

pub use relay::OutboxRelay;
pub use worker::{EnricherWorker, Handled};
