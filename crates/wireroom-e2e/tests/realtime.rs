//! Real-time delivery end to end: Postgres → outbox relay → NATS → two gateway replicas →
//! WebSocket / SSE clients.
//!
//! `WIREROOM_RT_CLIENTS` sets the number of simulated WebSocket subscribers (default 200; the M3
//! acceptance run uses 10000).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test helpers outside #[test] fns

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;
use url::Url;
use wireroom_bus::subjects::item_subject;
use wireroom_bus::{Bus, ItemSink};
use wireroom_config::{AppConfig, ConfigLoader, MeilisearchConfig, Secret, load_taxonomy};
use wireroom_core::{
    CategoryId, ClassificationMeta, Entities, Importance, Item, ItemType, LanguageCode,
    ReliabilityTier, SourceId, SourceRef, Taxonomy,
};
use wireroom_enricher::OutboxRelay;
use wireroom_filter::{Filter, FilterLimits, ValidFilter};
use wireroom_gateway::{ApiDeps, LimiterBackend, build_router};
use wireroom_search::{MeiliSearch, SearchIndex};
use wireroom_storage::items::{OutboxMessage, upsert_item};
use wireroom_telemetry::Readiness;
use wireroom_testkit::{TestNats, TestPostgres};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const COUNTRIES: [&str; 4] = ["GB", "FR", "IN", "DE"];
const CATEGORIES: [&str; 3] = ["politics", "sport", "economy-business"];

fn taxonomy() -> Arc<Taxonomy> {
    Arc::new(
        load_taxonomy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy"))
            .unwrap(),
    )
}

fn item(tax: &Taxonomy, n: usize) -> Item {
    let now = time::OffsetDateTime::now_utc();
    let country = COUNTRIES[n % COUNTRIES.len()];
    Item {
        id: Ulid::generate(),
        item_type: if n.is_multiple_of(7) {
            ItemType::Event
        } else {
            ItemType::News
        },
        title: format!("Live item {n}"),
        summary: None,
        url: Some(Url::parse(&format!("https://live.example/{n}/{}", Ulid::generate())).unwrap()),
        image_url: None,
        source: SourceRef {
            id: SourceId::parse("live-source").unwrap(),
            name: "Live".into(),
            domain: None,
            country: None,
            reliability_tier: ReliabilityTier::new(2).unwrap(),
        },
        published_at: now,
        ingested_at: now,
        updated_at: now,
        language: LanguageCode::parse("en").unwrap(),
        translations: vec![],
        category: Some(CategoryId::parse(CATEGORIES[n % CATEGORIES.len()]).unwrap()),
        subcategory: None,
        tags: vec![],
        region: tax.region_for_country(country).unwrap(),
        scope: None,
        geo: None,
        geo_precision: None,
        event: None,
        entities: Entities::default(),
        sentiment: None,
        importance: Importance::new(0.5).unwrap(),
        cluster_id: None,
        market: None,
        classification: ClassificationMeta::default(),
        extra: Value::Null,
    }
}

/// Stores an item; the running outbox relay publishes it.
async fn store(pool: &sqlx::PgPool, item: &Item) -> Item {
    let (_, stored) = upsert_item(
        pool,
        item.clone(),
        &[format!("live:{}", item.id)],
        &OutboxMessage {
            subject: item_subject(item),
        },
    )
    .await
    .unwrap();
    stored
}

struct Env {
    _pg: TestPostgres,
    _nats: TestNats,
    pool: sqlx::PgPool,
    tax: Arc<Taxonomy>,
    replicas: Vec<SocketAddr>,
    cancel: CancellationToken,
}

impl Drop for Env {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn config(pg: &str, nats: &str) -> AppConfig {
    let mut config = ConfigLoader::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config"),
        "development",
    )
    .load()
    .unwrap();
    config.database.url = Secret::new(pg.parse().unwrap());
    config.database.max_connections = 30;
    config.nats.url = nats.parse().unwrap();
    config.gateway.rate_limit.requests_per_minute = 10_000_000;
    config.gateway.realtime.max_connections_per_ip = 100_000;
    config.gateway.realtime.max_subscriptions_per_connection = 3;
    config
}

async fn setup() -> Env {
    let (pg, nats) = tokio::join!(TestPostgres::start(), TestNats::start());
    let (pg, nats) = (pg.unwrap(), nats.unwrap());
    let config = config(pg.url(), nats.url());
    let pool = wireroom_storage::connect_lazy(&config.database).unwrap();
    wireroom_storage::migrate(&pool).await.unwrap();
    let tax = taxonomy();
    let cancel = CancellationToken::new();

    let bus = Bus::connect(&config.nats, "e2e-relay").await.unwrap();
    bus.ensure_streams().await.unwrap();
    let sink: Arc<dyn ItemSink> = Arc::new(bus);
    tokio::spawn(
        OutboxRelay::new(pool.clone(), sink, 200, Duration::from_millis(20)).run(cancel.clone()),
    );

    // Search is unused by the real-time endpoints; point it at a closed port.
    let search: Arc<dyn SearchIndex> = Arc::new(
        MeiliSearch::new(&MeilisearchConfig {
            url: "http://127.0.0.1:9".parse().unwrap(),
            api_key: None,
            index: "items".into(),
        })
        .unwrap(),
    );
    let mut replicas = Vec::new();
    for n in 0..2 {
        let bus = Bus::connect(&config.nats, &format!("e2e-gateway-{n}"))
            .await
            .unwrap();
        let router = build_router(ApiDeps {
            pool: pool.clone(),
            search: Arc::clone(&search),
            taxonomy: Arc::clone(&tax),
            calendar: Arc::new(
                wireroom_config::load_markets(
                    &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/markets.yaml"),
                )
                .unwrap(),
            ),
            gateway: config.gateway.clone(),
            bus: Some(bus),
            readiness: Readiness::new(Duration::from_secs(2)),
            enricher_consumer: "enricher".into(),
            stream_names: vec!["RAW".into(), "ITEMS".into(), "DLQ".into()],
            limiter: LimiterBackend::Memory,
            retention_defaults: config.retention.default_settings(),
            shutdown: cancel.clone(),
        })
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        replicas.push(listener.local_addr().unwrap());
        let stop = cancel.clone();
        tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move { stop.cancelled().await })
            .await
            .unwrap();
        });
    }
    Env {
        _pg: pg,
        _nats: nats,
        pool,
        tax,
        replicas,
        cancel,
    }
}

async fn connect(addr: SocketAddr) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/v1/ws"))
        .await
        .unwrap();
    let hello = next_json(&mut ws).await;
    assert_eq!(hello["op"], "hello", "{hello}");
    ws
}

async fn send(ws: &mut Ws, value: &Value) {
    ws.send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

/// Next JSON text frame (skips pings).
async fn next_json(ws: &mut Ws) -> Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(30), ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => return serde_json::from_str(t.as_str()).unwrap(),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            other => panic!("unexpected websocket event: {other:?}"),
        }
    }
}

/// Waits for a frame with `op`, collecting `item` frames seen on the way.
async fn until_op(ws: &mut Ws, op: &str, items: &mut Vec<Value>) -> Value {
    loop {
        let frame = next_json(ws).await;
        if frame["op"] == op {
            return frame;
        }
        if frame["op"] == "item" {
            items.push(frame);
        } else {
            panic!("expected `{op}`, got {frame}");
        }
    }
}

fn filters(tax: &Taxonomy) -> Vec<(Value, ValidFilter)> {
    let raw = [
        json!({ "country": ["GB"] }),
        json!({ "country": ["FR", "DE"] }),
        json!({ "category": ["politics"] }),
        json!({ "bloc": ["EU"] }),
        json!({ "type": ["event"] }),
        json!({}),
        json!({ "country": ["IN"], "category": ["sport"] }),
        json!({ "q": "ITEM 1" }), // full text: every term starts a word
        json!({ "q": "tem" }),    // mid-word: matches nothing
    ];
    raw.into_iter()
        .map(|v| {
            let f: Filter = serde_json::from_value(v.clone()).unwrap();
            let valid = f
                .validate(
                    tax,
                    FilterLimits::default(),
                    time::OffsetDateTime::now_utc(),
                )
                .unwrap();
            (v, valid)
        })
        .collect()
}

fn ids(frames: &[Value]) -> Vec<String> {
    frames
        .iter()
        .map(|f| f["data"]["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario
async fn two_replicas_deliver_exactly_the_matching_items() {
    let env = setup().await;
    let clients: usize = std::env::var("WIREROOM_RT_CLIENTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let filters = Arc::new(filters(&env.tax));

    // Connect and subscribe. `since` = now makes the server confirm (via `caught_up`) that its
    // bus subscription is active before we publish anything.
    let started = Instant::now();
    let mut sockets = Vec::with_capacity(clients);
    let mut handles = Vec::new();
    for chunk_start in (0..clients).step_by(250) {
        let chunk_end = (chunk_start + 250).min(clients);
        for n in chunk_start..chunk_end {
            let addr = env.replicas[n % env.replicas.len()];
            let filters = Arc::clone(&filters);
            handles.push(tokio::spawn(async move {
                let mut ws = connect(addr).await;
                let since = Ulid::generate().to_string();
                send(&mut ws, &json!({ "op": "subscribe", "id": "s", "filter": filters[n % filters.len()].0, "since": since })).await;
                let mut early = Vec::new();
                until_op(&mut ws, "subscribed", &mut early).await;
                let caught = until_op(&mut ws, "caught_up", &mut early).await;
                assert_eq!(caught["count"], 0, "{caught}");
                (n, ws)
            }));
        }
        for h in handles.drain(..) {
            sockets.push(h.await.unwrap());
        }
    }
    let connect_secs = started.elapsed().as_secs_f64();

    // Publish through the real path: Postgres + outbox → relay → NATS.
    let published: Vec<Item> = {
        let mut out = Vec::new();
        for n in 0..40 {
            out.push(store(&env.pool, &item(&env.tax, n)).await);
        }
        out
    };
    let started = Instant::now();

    let mut checks = Vec::new();
    for (n, mut ws) in sockets {
        let expected: BTreeSet<String> = published
            .iter()
            .filter(|i| filters[n % filters.len()].1.matches(i))
            .map(|i| i.id.to_string())
            .collect();
        checks.push(tokio::spawn(async move {
            let mut got = Vec::new();
            while got.len() < expected.len() {
                let frame = next_json(&mut ws).await;
                assert_eq!(frame["op"], "item", "{frame}");
                assert_eq!(frame["sub"], json!(["s"]));
                got.push(frame["data"]["id"].as_str().unwrap().to_owned());
            }
            // Nothing extra arrives.
            if let Ok(Some(Ok(Message::Text(t)))) =
                tokio::time::timeout(Duration::from_millis(300), ws.next()).await
            {
                panic!("unexpected extra frame: {t}");
            }
            let unique: BTreeSet<String> = got.iter().cloned().collect();
            assert_eq!(unique.len(), got.len(), "duplicates delivered");
            assert_eq!(unique, expected);
            got.len()
        }));
    }
    let mut delivered = 0;
    for c in checks {
        delivered += c.await.unwrap();
    }
    eprintln!(
        "realtime: {clients} clients on 2 replicas connected+subscribed in {connect_secs:.2}s; \
         {} items -> {delivered} deliveries verified in {:.2}s",
        published.len(),
        started.elapsed().as_secs_f64()
    );
}

#[tokio::test]
async fn catch_up_has_no_gaps_or_duplicates_at_the_boundary() {
    let env = setup().await;
    let mut history = Vec::new();
    for n in 0..20 {
        history.push(store(&env.pool, &item(&env.tax, n)).await);
    }
    history.sort_by_key(|i| i.id);
    let since = history[5].id;

    // Keep publishing while the client subscribes and replays.
    let pool = env.pool.clone();
    let tax = Arc::clone(&env.tax);
    let publisher = tokio::spawn(async move {
        let mut live = Vec::new();
        for n in 100..160 {
            live.push(store(&pool, &item(&tax, n)).await);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        live
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    let mut ws = connect(env.replicas[0]).await;
    send(
        &mut ws,
        &json!({ "op": "subscribe", "id": "all", "filter": {}, "since": since.to_string() }),
    )
    .await;
    let mut frames = Vec::new();
    until_op(&mut ws, "subscribed", &mut frames).await;
    let caught = until_op(&mut ws, "caught_up", &mut frames).await;
    assert_eq!(caught["truncated"], false);
    let live = publisher.await.unwrap();

    let expected: BTreeSet<String> = history
        .iter()
        .chain(live.iter())
        .filter(|i| i.id > since)
        .map(|i| i.id.to_string())
        .collect();
    while frames.len() < expected.len() {
        let frame = next_json(&mut ws).await;
        assert_eq!(frame["op"], "item", "{frame}");
        frames.push(frame);
    }
    let got = ids(&frames);
    if let Ok(Some(Ok(Message::Text(t)))) =
        tokio::time::timeout(Duration::from_millis(500), ws.next()).await
    {
        let mut seen = BTreeSet::new();
        let dups: Vec<(usize, &String)> = got
            .iter()
            .enumerate()
            .filter(|(_, id)| !seen.insert(*id))
            .collect();
        let first: Vec<usize> = dups
            .iter()
            .map(|(_, id)| got.iter().position(|g| g == *id).unwrap())
            .collect();
        let missing: Vec<&String> = expected.iter().filter(|e| !got.contains(e)).collect();
        panic!(
            "unexpected extra frame: {t}\ncaught_up={caught}\ndups={dups:?} first_at={first:?}\nmissing={missing:?} history_since_count={}",
            history.iter().filter(|i| i.id > since).count()
        );
    }
    let unique: BTreeSet<String> = got.iter().cloned().collect();
    assert_eq!(
        unique.len(),
        got.len(),
        "duplicate at the catch-up boundary"
    );
    assert_eq!(unique, expected, "gap at the catch-up boundary");
    // History is replayed oldest first.
    let replayed = &got[..usize::try_from(caught["count"].as_u64().unwrap()).unwrap()];
    assert!(
        replayed.windows(2).all(|w| w[0] < w[1]),
        "history out of order"
    );
}

#[tokio::test]
async fn sse_resumes_from_last_event_id() {
    let env = setup().await;
    let mut history = Vec::new();
    for n in 0..8 {
        history.push(store(&env.pool, &item(&env.tax, n)).await);
    }
    history.sort_by_key(|i| i.id);
    let gb: Vec<String> = history
        .iter()
        .filter(|i| {
            i.region
                .country
                .as_ref()
                .is_some_and(|c| c.as_str() == "GB")
        })
        .map(|i| i.id.to_string())
        .collect();
    assert_ne!(gb.len(), 0);
    let client = reqwest_client();
    let mut response = client
        .get(format!("http://{}/v1/stream?country=GB", env.replicas[1]))
        .header("last-event-id", Ulid::from_parts(0, 0).to_string())
        .send()
        .await
        .unwrap();
    // A zero ULID is far outside the catch-up window.
    assert_eq!(response.status(), 400);
    let oldest = history[0].id;
    response = client
        .get(format!("http://{}/v1/stream?country=GB", env.replicas[1]))
        .header("last-event-id", oldest.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let expected: Vec<String> = gb
        .into_iter()
        .filter(|id| *id > oldest.to_string())
        .collect();
    let mut text = String::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !text.contains("event: caught_up") && Instant::now() < deadline {
        let chunk = tokio::time::timeout(Duration::from_secs(10), response.chunk())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        text.push_str(std::str::from_utf8(&chunk).unwrap());
    }
    let event_ids: Vec<String> = text
        .lines()
        .filter_map(|l| l.strip_prefix("id: ").or_else(|| l.strip_prefix("id:")))
        .map(|s| s.trim().to_owned())
        .collect();
    assert_eq!(event_ids, expected, "{text}");

    // A live item arrives after the replay.
    let live = store(&env.pool, &item(&env.tax, 0)).await; // n = 0 → GB
    let mut text = String::new();
    while !text.contains(&live.id.to_string()) {
        let chunk = tokio::time::timeout(Duration::from_secs(10), response.chunk())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        text.push_str(std::str::from_utf8(&chunk).unwrap());
    }
}

fn reqwest_client() -> reqwest::Client {
    #[allow(deprecated)] // same provider as the services (ADR-0008)
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder().build().unwrap()
}

#[tokio::test]
async fn protocol_errors_and_limits() {
    let env = setup().await;
    let mut ws = connect(env.replicas[0]).await;
    let mut none = Vec::new();

    send(&mut ws, &json!({ "op": "ping", "ts": 42 })).await;
    let pong = until_op(&mut ws, "pong", &mut none).await;
    assert_eq!(pong["ts"], 42);

    ws.send(Message::Text("not json".into())).await.unwrap();
    let err = until_op(&mut ws, "error", &mut none).await;
    assert_eq!(err["problem"]["status"], 400);

    send(
        &mut ws,
        &json!({ "op": "subscribe", "id": "bad", "filter": { "country": ["XX"] } }),
    )
    .await;
    let err = until_op(&mut ws, "error", &mut none).await;
    assert_eq!(err["id"], "bad");
    assert!(
        err["problem"]["type"]
            .as_str()
            .unwrap()
            .ends_with("/invalid-filter"),
        "{err}"
    );

    send(
        &mut ws,
        &json!({ "op": "subscribe", "id": "b", "channel": "briefs", "key": "global" }),
    )
    .await;
    let err = until_op(&mut ws, "error", &mut none).await;
    assert!(err["problem"]["detail"].as_str().unwrap().contains("M5b"));

    for id in ["a", "b", "sys"] {
        let msg = if id == "sys" {
            json!({ "op": "subscribe", "id": id, "channel": "system" })
        } else {
            json!({ "op": "subscribe", "id": id, "filter": { "country": ["GB"] } })
        };
        send(&mut ws, &msg).await;
        let ok = until_op(&mut ws, "subscribed", &mut none).await;
        assert_eq!(ok["id"], id);
    }
    send(
        &mut ws,
        &json!({ "op": "subscribe", "id": "a", "filter": {} }),
    )
    .await;
    let err = until_op(&mut ws, "error", &mut none).await;
    assert!(
        err["problem"]["detail"]
            .as_str()
            .unwrap()
            .contains("already exists"),
        "{err}"
    );
    send(
        &mut ws,
        &json!({ "op": "subscribe", "id": "d", "filter": {} }),
    )
    .await;
    let err = until_op(&mut ws, "error", &mut none).await;
    assert!(
        err["problem"]["detail"]
            .as_str()
            .unwrap()
            .contains("at most 3"),
        "{err}"
    );

    send(&mut ws, &json!({ "op": "list" })).await;
    let list = until_op(&mut ws, "subscriptions", &mut none).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 3, "{list}");

    send(&mut ws, &json!({ "op": "unsubscribe", "id": "a" })).await;
    until_op(&mut ws, "unsubscribed", &mut none).await;
    send(&mut ws, &json!({ "op": "unsubscribe", "id": "a" })).await;
    let err = until_op(&mut ws, "error", &mut none).await;
    assert_eq!(err["problem"]["status"], 404);

    // Shutdown: every connection is told to reconnect, then closed.
    env.cancel.cancel();
    let frame = loop {
        let frame = next_json(&mut ws).await;
        if frame["op"] == "reconnect" {
            break frame;
        }
    };
    assert!(frame["after_ms"].as_u64().unwrap() >= 1000);
}
