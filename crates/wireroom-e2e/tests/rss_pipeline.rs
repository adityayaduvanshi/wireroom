//! RSS ingestion end to end: feed (wiremock) → scheduler → NATS RAW → enricher → Postgres
//! (+ outbox) → NATS ITEMS. Also covers restarts without duplicates, failure health and hot reload.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test helpers outside #[test] fns

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use wireroom_bus::{Bus, ItemSink, RawSink};
use wireroom_config::{
    AppConfig, ConfigLoader, HumanDuration, RateLimitBackend, Secret, load_taxonomy,
};
use wireroom_enrich::Pipeline;
use wireroom_enricher::{EnricherWorker, Handled, OutboxRelay};
use wireroom_ingest::{
    PollOutcome, Scheduler, build_fetch_context, build_limiter, load_and_sync, spawn_watcher,
};
use wireroom_storage::items::{UpsertOutcome, count_items};
use wireroom_storage::sources::{HealthStatus, source_health};
use wireroom_storage::taxonomy::sync_taxonomy;
use wireroom_storage::{connect_lazy, migrate};
use wireroom_testkit::{TestNats, TestPostgres};

fn ms(v: u64) -> HumanDuration {
    HumanDuration::new(Duration::from_millis(v))
}

fn item_xml(n: u32) -> String {
    let titles = [
        "Parliament approves the national budget after a marathon overnight session",
        "Central bank holds interest rates steady as inflation continues to cool",
        "Storm warning issued for the north coast as heavy rain is expected tonight",
        "Government announces new plan to expand public transport in major cities",
    ];
    format!(
        "<item><title>{}</title><link>https://news.example/story/{n}?utm_source=rss</link>\
         <guid>story-{n}</guid><description>Officials said on Thursday that the measure would take effect next year after a final vote.</description>\
         <pubDate>Thu, 10 Dec 2026 0{n}:00:00 GMT</pubDate></item>",
        titles[(n as usize - 1) % titles.len()]
    )
}

fn feed(items: &[u32]) -> String {
    let body: String = items.iter().map(|&n| item_xml(n)).collect();
    format!(
        r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Example</title><language>en</language>{body}</channel></rss>"#
    )
}

async fn serve_feed(server: &MockServer, items: &[u32]) {
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(200).set_body_string("User-agent: *\nAllow: /\n"))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/feed.xml"))
        .respond_with(ResponseTemplate::new(200).set_body_string(feed(items)))
        .mount(server)
        .await;
}

fn write_source(dir: &Path, file: &str, id: &str, url: &str) {
    std::fs::write(
        dir.join(file),
        format!(
            "- id: {id}\n  type: rss\n  name: Example {id}\n  url: \"{url}\"\n  \
             defaults: {{ language: en, category: politics, region: {{ country: GB }}, scope: national }}\n  \
             reliability_tier: 2\n  poll: {{ min_interval: 1s, max_interval: 10s }}\n"
        ),
    )
    .unwrap();
}

fn config(pg: &str, nats: &str, sources: PathBuf) -> AppConfig {
    let mut c = ConfigLoader::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config"),
        "development",
    )
    .load()
    .unwrap();
    c.database.url = Secret::new(pg.parse().unwrap());
    c.nats.url = nats.parse().unwrap();
    c.sources.dir = sources;
    c.fetch.per_domain.backend = RateLimitBackend::Memory;
    c.fetch.per_domain.requests_per_minute = 6000;
    c.fetch.max_retries = 0;
    c.fetch.circuit_breaker.failure_threshold = 3;
    c.ingest.tick = ms(100);
    c.ingest.lease = ms(60_000);
    c.enricher.ack_wait = ms(10_000);
    c.enricher.retry_delay = ms(200);
    c.enricher.outbox_interval = ms(50);
    c
}

async fn wait_for<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..200 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn items_stream_count(bus: &Bus) -> u64 {
    let js = async_nats::jetstream::new(bus.client().clone());
    js.get_stream("ITEMS")
        .await
        .unwrap()
        .info()
        .await
        .unwrap()
        .state
        .messages
}

async fn force_due(pool: &PgPool) {
    sqlx::query("UPDATE source_state SET next_poll_at = now() - interval '1 second', lease_owner = NULL, lease_until = NULL")
        .execute(pool)
        .await
        .unwrap();
}

async fn scheduler(cfg: &AppConfig, pool: &PgPool, bus: &Bus, owner: &str) -> Arc<Scheduler> {
    let (registry, _) = load_and_sync(&cfg.sources.dir, pool, &cfg.fetch.poll)
        .await
        .unwrap();
    let (limiter, _) = build_limiter(cfg).await.unwrap();
    let sink: Arc<dyn RawSink> = Arc::new(bus.clone());
    Arc::new(Scheduler::new(
        pool.clone(),
        Arc::new(RwLock::new(registry)),
        build_fetch_context(cfg, limiter).unwrap(),
        sink,
        cfg.ingest.clone(),
        owner.to_owned(),
    ))
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, step by step
async fn rss_items_flow_end_to_end_without_duplicates() {
    let (pg, nats) = tokio::join!(TestPostgres::start(), TestNats::start());
    let (pg, nats) = (pg.unwrap(), nats.unwrap());
    let server = MockServer::start().await;
    serve_feed(&server, &[1, 2, 3]).await;
    let sources = tempfile::tempdir().unwrap();
    write_source(
        sources.path(),
        "test.yaml",
        "example",
        &format!("{}/feed.xml", server.uri()),
    );
    let cfg = config(pg.url(), nats.url(), sources.path().to_owned());

    let pool = connect_lazy(&cfg.database).unwrap();
    migrate(&pool).await.unwrap();
    let taxonomy = Arc::new(load_taxonomy(&cfg.taxonomy.dir).unwrap());
    sync_taxonomy(&pool, &taxonomy).await.unwrap();
    let bus = Bus::connect(&cfg.nats, "e2e").await.unwrap();
    bus.ensure_streams().await.unwrap();

    // Enricher: consumer + outbox relay.
    let cancel = CancellationToken::new();
    let knowledge =
        wireroom_enrich::Knowledge::load(&cfg.taxonomy.dir, &cfg.enricher.rules_dir, &taxonomy)
            .unwrap();
    let pipeline = Arc::new(Pipeline::standard(
        Arc::clone(&taxonomy),
        &cfg.enricher,
        knowledge,
    ));
    let worker = Arc::new(EnricherWorker::new(
        pool.clone(),
        pipeline,
        cfg.enricher.clone(),
    ));
    let consuming = tokio::spawn(Arc::clone(&worker).run(bus.clone(), cancel.clone()));
    let item_sink: Arc<dyn ItemSink> = Arc::new(bus.clone());
    let relaying = tokio::spawn(
        OutboxRelay::new(pool.clone(), item_sink, 100, Duration::from_millis(50))
            .run(cancel.clone()),
    );

    // First poll: three new items flow all the way through.
    let first = scheduler(&cfg, &pool, &bus, "replica-a").await;
    force_due(&pool).await;
    assert_eq!(
        first.run_once().await,
        vec![("example".to_owned(), PollOutcome::Published(3))]
    );
    wait_for("3 stored items", || async {
        count_items(&pool, None).await.unwrap() == 3
    })
    .await;
    wait_for("3 relayed items", || async {
        items_stream_count(&bus).await == 3
    })
    .await;

    let (title, lang, continent, category, url): (
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT title, language, continent, category, url FROM items WHERE guid = 'story-1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(title.starts_with("Parliament approves"));
    assert_eq!(lang, "en");
    assert_eq!(continent.as_deref(), Some("europe"));
    assert_eq!(category.as_deref(), Some("politics"));
    assert_eq!(
        url.as_deref(),
        Some("https://news.example/story/1"),
        "tracking params stripped"
    );

    // Restart with a new replica id; the feed gained one entry → exactly one new item.
    serve_feed(&server, &[1, 2, 3, 4]).await;
    let restarted = scheduler(&cfg, &pool, &bus, "replica-b").await;
    force_due(&pool).await;
    assert_eq!(
        restarted.run_once().await,
        vec![("example".to_owned(), PollOutcome::Published(1))]
    );
    wait_for("4 stored items", || async {
        count_items(&pool, None).await.unwrap() == 4
    })
    .await;
    wait_for("4 relayed items", || async {
        items_stream_count(&bus).await == 4
    })
    .await;

    // Lost ingest state: everything is re-fetched, but the bus de-duplicates by message id.
    sqlx::query("UPDATE source_state SET seen_guids = '{}', etag = NULL, last_modified = NULL")
        .execute(&pool)
        .await
        .unwrap();
    force_due(&pool).await;
    assert_eq!(
        restarted.run_once().await,
        vec![("example".to_owned(), PollOutcome::Published(0))]
    );

    // Even if a raw item reaches the enricher again, storage is idempotent.
    let raw = wireroom_sources::rss::parse_feed(
        feed(&[2]).as_bytes(),
        &wireroom_sources::SourceRegistry::load(sources.path())
            .unwrap()
            .get("example")
            .unwrap()
            .definition
            .snapshot(),
        time_now(),
    )
    .unwrap()
    .remove(0);
    assert_eq!(
        worker.handle(raw).await,
        Handled::Stored(UpsertOutcome::Unchanged)
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(count_items(&pool, None).await.unwrap(), 4);
    let distinct: i64 = sqlx::query_scalar("SELECT count(DISTINCT url) FROM items")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(distinct, 4);
    assert_eq!(
        items_stream_count(&bus).await,
        4,
        "unchanged items are not re-published"
    );

    // Health is visible.
    let health = source_health(&pool).await.unwrap();
    assert_eq!(health.len(), 1);
    assert_eq!(health[0].status, HealthStatus::Ok);
    assert_eq!(health[0].polls_total, 3);
    assert_eq!(health[0].items_total, 4);

    // Failures degrade health and back off.
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/feed.xml"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    force_due(&pool).await;
    let outcome = restarted.run_once().await;
    assert!(
        matches!(&outcome[0].1, PollOutcome::Failed(e) if e.contains("http_5xx")),
        "{outcome:?}"
    );
    let health = source_health(&pool).await.unwrap();
    assert_eq!(health[0].status, HealthStatus::Degraded);
    assert_eq!(health[0].last_error_kind.as_deref(), Some("http_5xx"));
    assert!(
        health[0].next_poll_at > time_now(),
        "backoff schedules the next poll in the future"
    );

    cancel.cancel();
    consuming.await.unwrap().unwrap();
    relaying.await.unwrap();
}

fn time_now() -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc()
}

#[tokio::test]
async fn hot_reload_adds_sources_without_restart() {
    let pg = TestPostgres::start().await.unwrap();
    let sources = tempfile::tempdir().unwrap();
    write_source(
        sources.path(),
        "a.yaml",
        "first",
        "https://a.example/feed.xml",
    );
    let cfg = config(pg.url(), "nats://127.0.0.1:1", sources.path().to_owned());
    let pool = connect_lazy(&cfg.database).unwrap();
    migrate(&pool).await.unwrap();

    let (registry, report) = load_and_sync(&cfg.sources.dir, &pool, &cfg.fetch.poll)
        .await
        .unwrap();
    assert_eq!(report.added, 1);
    let handle = Arc::new(RwLock::new(registry));
    let cancel = CancellationToken::new();
    let watcher = spawn_watcher(
        cfg.sources.dir.clone(),
        pool.clone(),
        cfg.fetch.poll.clone(),
        Arc::clone(&handle),
        cancel.clone(),
    )
    .unwrap();

    write_source(
        sources.path(),
        "b.yaml",
        "second",
        "https://b.example/feed.xml",
    );
    wait_for("registry to pick up the new file", || {
        let handle = Arc::clone(&handle);
        async move { handle.read().unwrap().len() == 2 }
    })
    .await;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM sources WHERE removed_at IS NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 2);

    // A broken edit keeps the previous registry.
    std::fs::write(
        sources.path().join("b.yaml"),
        "- { id: second, type: nope, name: B }\n",
    )
    .unwrap();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(handle.read().unwrap().len(), 2);

    // Removing a file marks the source removed.
    std::fs::remove_file(sources.path().join("b.yaml")).unwrap();
    wait_for("source removal", || {
        let handle = Arc::clone(&handle);
        async move { handle.read().unwrap().len() == 1 }
    })
    .await;

    cancel.cancel();
    watcher.await.unwrap();
}
