//! Data retention end to end (ADR-0017): admin API (host check, CORS, validation, preview,
//! save, run) → retention job → Postgres, dedupe keys, daily counters and Meilisearch.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test helpers outside #[test] fns

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use ulid::Ulid;
use url::Url;
use wireroom_config::{ConfigLoader, MeilisearchConfig, Secret, load_taxonomy};
use wireroom_core::{
    ClassificationMeta, Entities, EventData, EventKind, EventStatus, GeoPoint, GeoPrecision,
    Importance, Item, ItemType, LanguageCode, ReliabilityTier, Severity, SourceId, SourceRef,
    Taxonomy,
};
use wireroom_intel_worker::admin;
use wireroom_intel_worker::retention::RetentionJob;
use wireroom_search::{MeiliSearch, SearchIndex};
use wireroom_storage::items::{OutboxMessage, UpsertOutcome, upsert_item};
use wireroom_testkit::{MEILI_TEST_KEY, TestMeili, TestPostgres};

const DAY: i64 = 86_400;

struct Ages {
    published: Duration,
    ingested: Duration,
    updated: Duration,
}

fn news(tax: &Taxonomy, title: &str, ages: &Ages) -> Item {
    let now = OffsetDateTime::now_utc();
    Item {
        id: Ulid::generate(),
        item_type: ItemType::News,
        title: title.to_owned(),
        summary: None,
        url: Some(
            Url::parse(&format!("https://news.example/{}", title.replace(' ', "-"))).unwrap(),
        ),
        image_url: None,
        source: SourceRef {
            id: SourceId::parse("test-source").unwrap(),
            name: "Test".into(),
            domain: None,
            country: None,
            reliability_tier: ReliabilityTier::new(2).unwrap(),
        },
        published_at: now - ages.published,
        ingested_at: now - ages.ingested,
        updated_at: now - ages.updated,
        language: LanguageCode::parse("en").unwrap(),
        translations: vec![],
        category: None,
        subcategory: None,
        tags: vec![],
        region: tax.region_for_country("GB").unwrap(),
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

fn event(
    tax: &Taxonomy,
    title: &str,
    kind: EventKind,
    status: EventStatus,
    ends_ago: Option<Duration>,
    ages: &Ages,
) -> Item {
    let mut i = news(tax, title, ages);
    i.item_type = ItemType::Event;
    i.geo = GeoPoint::new(51.5, -0.1).ok();
    i.geo_precision = Some(GeoPrecision::Exact);
    i.event = Some(EventData {
        kind,
        severity: Severity::clamped(0.5),
        native_severity: None,
        status,
        starts_at: Some(i.published_at),
        ends_at: ends_ago.map(|d| OffsetDateTime::now_utc() - d),
        geometry: None,
    });
    i
}

fn ages(published_secs: i64, ingested_secs: i64, updated_secs: i64) -> Ages {
    Ages {
        published: Duration::seconds(published_secs),
        ingested: Duration::seconds(ingested_secs),
        updated: Duration::seconds(updated_secs),
    }
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    host: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, host);
    let body = match body {
        Some(b) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let mut request = request.body(body).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 50_000))));
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

const HOST: &str = "localhost:9190";

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, step by step
async fn retention_deletes_expired_data_everywhere() {
    let (pg, meili) = tokio::join!(TestPostgres::start(), TestMeili::start());
    let (pg, meili) = (pg.unwrap(), meili.unwrap());
    let tax = Arc::new(
        load_taxonomy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy"))
            .unwrap(),
    );
    let mut config = ConfigLoader::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config"),
        "development",
    )
    .load()
    .unwrap();
    config.database.url = Secret::new(pg.url().parse().unwrap());
    let pool = wireroom_storage::connect_lazy(&config.database).unwrap();
    wireroom_storage::migrate(&pool).await.unwrap();

    let old_news = news(&tax, "old story", &ages(10 * DAY, 10 * DAY, 10 * DAY));
    let fresh_news = news(&tax, "fresh story", &ages(3_600, 3_600, 3_600));
    // Published long ago but only just ingested: counted before it may be deleted.
    let late_news = news(&tax, "late story", &ages(10 * DAY, 10, 10));
    let old_flight = event(
        &tax,
        "old flight",
        EventKind::Flight,
        EventStatus::Active,
        None,
        &ages(7_200, 7_200, 7_200),
    );
    let live_flight = event(
        &tax,
        "live flight",
        EventKind::Flight,
        EventStatus::Active,
        None,
        &ages(60, 60, 60),
    );
    let ended_quake = event(
        &tax,
        "ended quake",
        EventKind::Earthquake,
        EventStatus::Closed,
        None,
        &ages(3 * DAY, 3 * DAY, 3 * DAY),
    );
    let active_storm = event(
        &tax,
        "active storm",
        EventKind::Cyclone,
        EventStatus::Active,
        None,
        &ages(3 * DAY, 3 * DAY, 3 * DAY),
    );
    let ended_storm = event(
        &tax,
        "ended storm",
        EventKind::Cyclone,
        EventStatus::Active,
        Some(Duration::seconds(3 * DAY)),
        &ages(4 * DAY, 4 * DAY, 3 * DAY),
    );
    let items = vec![
        old_news.clone(),
        fresh_news.clone(),
        late_news.clone(),
        old_flight.clone(),
        live_flight.clone(),
        ended_quake.clone(),
        active_storm.clone(),
        ended_storm.clone(),
    ];
    let outbox = OutboxMessage {
        subject: "items.t".into(),
    };
    for i in &items {
        upsert_item(&pool, i.clone(), &[format!("k:{}", i.title)], &outbox)
            .await
            .unwrap();
    }
    let search = MeiliSearch::new(&MeilisearchConfig {
        url: meili.url().parse().unwrap(),
        api_key: Some(Secret::new(MEILI_TEST_KEY.into())),
        index: "items".into(),
    })
    .unwrap();
    search.ensure_ready().await.unwrap();
    search.upsert(&items).await.unwrap();
    let search: Arc<dyn SearchIndex> = Arc::new(search);
    assert_eq!(search.stats().await.unwrap().documents, 8);

    let job = Arc::new(RetentionJob::new(
        pool.clone(),
        Arc::clone(&search),
        config.retention.default_settings(),
        2, // tiny batches: exercises the batch loop
        1_000,
    ));
    let app = admin::router(Arc::clone(&job), &config.admin);

    // DNS-rebinding protection: unknown Host names are refused.
    let (status, body) = call(
        &app,
        Method::GET,
        "/admin/retention",
        "evil.example:9190",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "{body}");

    // CORS: the dashboard origin may call it, others may not.
    let preflight = |origin: &'static str| {
        Request::builder()
            .method(Method::OPTIONS)
            .uri("/admin/retention")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, origin)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PUT")
            .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type")
            .body(Body::empty())
            .unwrap()
    };
    let ok = app
        .clone()
        .oneshot(preflight("http://localhost:3000"))
        .await
        .unwrap();
    assert_eq!(
        ok.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "http://localhost:3000"
    );
    let evil = app
        .clone()
        .oneshot(preflight("https://evil.example"))
        .await
        .unwrap();
    assert!(
        evil.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );

    // The view starts from the YAML defaults.
    let (status, view) = call(&app, Method::GET, "/admin/retention", HOST, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["settings"], view["defaults"]);
    assert_eq!(view["targets"].as_array().unwrap().len(), 8);
    assert_eq!(view["targets"][0]["rows"], 3, "{view}");
    assert_eq!(view["presets"][0]["id"], "free_tier");
    let free_tier = view["presets"][0]["policies"].clone();

    // Invalid settings are rejected field by field.
    let mut bad = view["settings"].clone();
    bad["policies"]["news"] = json!(60);
    bad["pressure_pct"] = json!(100);
    let (status, body) = call(&app, Method::PUT, "/admin/retention", HOST, Some(bad)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let fields: Vec<&str> = body["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["policies.news", "pressure_pct"]);

    // Preview of the free-tier preset: what the next run would delete.
    let mut settings = view["settings"].clone();
    settings["policies"] = free_tier;
    let (status, preview) = call(
        &app,
        Method::POST,
        "/admin/retention/preview",
        HOST,
        Some(settings.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let expired = |p: &Value, target: &str| {
        p["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["target"] == target)
            .unwrap()["expired_rows"]
            .clone()
    };
    assert_eq!(expired(&preview, "news"), 1, "{preview}");
    assert_eq!(expired(&preview, "flights"), 1, "{preview}");
    assert_eq!(expired(&preview, "events"), 2, "{preview}");
    assert!(
        preview["projected_bytes"].as_u64().unwrap() > 0,
        "{preview}"
    );
    assert_eq!(preview["unbounded"], json!(["daily_stats"]), "{preview}");

    // Save: logged per changed field.
    let (status, saved) = call(&app, Method::PUT, "/admin/retention", HOST, Some(settings)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["settings"]["policies"]["news"], 2 * DAY);
    let changes = saved["changes"].as_array().unwrap();
    assert!(
        changes.iter().any(|c| c["field"] == "policies.news"
            && c["old_value"] == "30d"
            && c["new_value"] == "2d"
            && c["client"] == "127.0.0.1"),
        "{saved}"
    );

    // Run now.
    let (status, run) = call(
        &app,
        Method::POST,
        "/admin/retention/run",
        HOST,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["trigger"], "manual");
    assert_eq!(run["deleted"]["news"], 1, "{run}");
    assert_eq!(run["deleted"]["flights"], 1, "{run}");
    assert_eq!(run["deleted"]["events"], 2, "{run}");
    assert_eq!(run["deleted"]["search_documents"], 4, "{run}");
    // Old and fresh news were counted; the just-ingested one waits for the next rollup.
    assert_eq!(run["deleted"]["stats_items_counted"], 2, "{run}");
    assert!(run["error"].is_null(), "{run}");

    let remaining: Vec<String> = sqlx::query_scalar("SELECT title FROM items ORDER BY title")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        remaining,
        ["active storm", "fresh story", "late story", "live flight"]
    );
    assert_eq!(search.stats().await.unwrap().documents, 4);
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM search_deletions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(queued, 0);

    // Dedupe keys: kept (orphaned) for deleted news and events, removed with the flight.
    let keys: Vec<(String, bool)> =
        sqlx::query_as("SELECT key, orphaned_at IS NOT NULL FROM item_keys ORDER BY key")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(keys.contains(&("k:old story".into(), true)), "{keys:?}");
    assert!(keys.contains(&("k:ended quake".into(), true)), "{keys:?}");
    assert!(keys.contains(&("k:fresh story".into(), false)), "{keys:?}");
    assert!(!keys.iter().any(|(k, _)| k == "k:old flight"), "{keys:?}");

    // A deleted article seen again in a feed is not imported again.
    let mut again = old_news.clone();
    again.id = Ulid::generate();
    let (outcome, _) = upsert_item(&pool, again, &["k:old story".into()], &outbox)
        .await
        .unwrap();
    assert_eq!(outcome, UpsertOutcome::Expired);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM items WHERE title = 'old story'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    // A flight seen again is a new sighting.
    let (outcome, _) = upsert_item(&pool, old_flight.clone(), &["k:old flight".into()], &outbox)
        .await
        .unwrap();
    assert_eq!(outcome, UpsertOutcome::Inserted);

    // Daily counters survive the deletion.
    let day = (OffsetDateTime::now_utc() - Duration::days(10)).date();
    let counters = wireroom_storage::retention::daily_stats(&pool, day)
        .await
        .unwrap();
    assert_eq!(
        counters.iter().map(|s| s.items).sum::<i32>(),
        1,
        "{counters:?}"
    );

    // Paused: nothing is deleted (the re-inserted old flight stays).
    let mut paused = saved["settings"].clone();
    paused["paused"] = json!(true);
    let (status, _) = call(&app, Method::PUT, "/admin/retention", HOST, Some(paused)).await;
    assert_eq!(status, StatusCode::OK);
    let (_, run) = call(
        &app,
        Method::POST,
        "/admin/retention/run",
        HOST,
        Some(json!({})),
    )
    .await;
    assert_eq!(run["paused"], true, "{run}");
    assert!(run["deleted"].get("flights").is_none(), "{run}");

    // History of both runs.
    let (_, view) = call(&app, Method::GET, "/admin/retention", HOST, None).await;
    assert_eq!(view["runs"].as_array().unwrap().len(), 2, "{view}");
    assert_eq!(view["settings"]["paused"], true);
}
