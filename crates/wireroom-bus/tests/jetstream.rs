//! Integration tests against a real NATS JetStream server.
#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers outside #[test] fns

use std::time::Duration;

use bytes::Bytes;
use time::OffsetDateTime;
use wireroom_bus::{Bus, ItemSink, RawSink};
use wireroom_config::{HumanDuration, NatsConfig, StreamConfig, StreamsConfig};
use wireroom_core::{
    RawItem, ReliabilityTier, SourceDefaults, SourceId, SourceRef, SourceSnapshot,
};
use wireroom_testkit::TestNats;

fn stream(name: &str) -> StreamConfig {
    StreamConfig {
        name: name.into(),
        max_age: HumanDuration::new(Duration::from_secs(3600)),
        duplicate_window: HumanDuration::new(Duration::from_secs(600)),
        max_bytes: 64 * 1024 * 1024,
    }
}

fn config(url: &str) -> NatsConfig {
    NatsConfig {
        url: url.parse().unwrap(),
        streams: StreamsConfig {
            raw: stream("RAW"),
            items: stream("ITEMS"),
            dlq: stream("DLQ"),
        },
    }
}

fn raw(guid: &str) -> RawItem {
    RawItem {
        source: SourceSnapshot {
            reference: SourceRef {
                id: SourceId::parse("test-feed").unwrap(),
                name: "Test".into(),
                domain: None,
                country: None,
                reliability_tier: ReliabilityTier::default(),
            },
            defaults: SourceDefaults::default(),
        },
        guid: Some(guid.into()),
        url: None,
        title: format!("Item {guid}"),
        summary: None,
        image_url: None,
        published_at: None,
        updated_at: None,
        fetched_at: OffsetDateTime::now_utc(),
        language: None,
        authors: vec![],
        categories: vec![],
        extra: serde_json::Value::Null,
        location: None,
        event: None,
        quote: None,
    }
}

#[tokio::test]
async fn publish_dedupe_consume_retry_and_dead_letter() {
    let nats = TestNats::start().await.unwrap();
    let bus = Bus::connect(&config(nats.url()), "test").await.unwrap();
    bus.ensure_streams().await.unwrap();
    bus.ensure_streams().await.unwrap(); // idempotent

    assert!(!bus.publish_raw(&raw("a")).await.unwrap().duplicate);
    assert!(
        bus.publish_raw(&raw("a")).await.unwrap().duplicate,
        "same identity is deduplicated"
    );
    assert!(!bus.publish_raw(&raw("b")).await.unwrap().duplicate);

    let mut consumer = bus
        .raw_consumer("worker", 2, Duration::from_secs(30))
        .await
        .unwrap();
    let first = consumer.next().await.unwrap().unwrap();
    assert_eq!(first.subject(), "raw.test-feed");
    assert_eq!(first.decode().unwrap().guid.as_deref(), Some("a"));
    first.ack().await.unwrap();

    // Second message: fail once, get it redelivered, then dead-letter it.
    let second = consumer.next().await.unwrap().unwrap();
    assert_eq!(second.delivered, 1);
    assert!(!second.is_last_attempt());
    second.retry(Duration::from_millis(100)).await.unwrap();
    let again = tokio::time::timeout(Duration::from_secs(10), consumer.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(again.decode().unwrap().guid.as_deref(), Some("b"));
    assert_eq!(again.delivered, 2);
    assert!(again.is_last_attempt());
    bus.dead_letter(again.subject(), again.payload(), "test failure")
        .await
        .unwrap();
    again.terminate().await.unwrap();

    let js = async_nats::jetstream::new(bus.client().clone());
    let mut dlq = js.get_stream("DLQ").await.unwrap();
    assert_eq!(dlq.info().await.unwrap().state.messages, 1);

    let published = bus
        .publish_item(
            "items.news.europe.gb.politics",
            "id-1",
            Bytes::from_static(b"{}"),
        )
        .await
        .unwrap();
    assert!(!published.duplicate);
}
