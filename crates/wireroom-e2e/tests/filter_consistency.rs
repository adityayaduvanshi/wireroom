//! Property test: for random items and random filters, the in-memory matcher, the SQL compiler
//! (Postgres) and the Meilisearch compiler select exactly the same items.
//!
//! `q` is compared between the matcher and SQL only: Meilisearch applies its own relevance search
//! (tokenization, prefix and typo tolerance) by design.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test helpers outside #[test] fns
#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_wrap
)] // generator code

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, TestCaseError, TestRunner};
use time::OffsetDateTime;
use time::macros::datetime;
use ulid::Ulid;
use url::Url;
use wireroom_config::{HumanDuration, MeilisearchConfig, Secret, load_taxonomy};
use wireroom_core::{
    CategoryId, ClassificationMeta, Entities, EventData, EventKind, EventStatus, GeoPoint,
    GeoPrecision, GeoScope, Importance, Item, ItemType, LanguageCode, MarketData, ReliabilityTier,
    Sentiment, Severity, SourceId, SourceRef, SubdivisionCode, Symbol, Tag, Taxonomy,
};
use wireroom_filter::{Filter, FilterLimits, LayerFilters, NearSpec, ValidFilter};
use wireroom_search::{MeiliSearch, SearchIndex, SearchRequest, SearchSort};
use wireroom_storage::items::{OutboxMessage, upsert_item};
use wireroom_storage::query::matching_ids;
use wireroom_storage::taxonomy::sync_taxonomy;
use wireroom_testkit::{MEILI_TEST_KEY, TestMeili, TestPostgres};

const ITEMS: usize = 300;
const FILTER_CASES: u32 = 160;
const BASE: OffsetDateTime = datetime!(2026-12-01 00:00 UTC);
const CLUSTERS: [&str; 2] = ["01JF00000000000000000000C1", "01JF00000000000000000000C2"];
const WORDS: [&str; 6] = ["storm", "election", "market", "Summit", "rally", "flood"];
/// `q` values: whole words, a prefix, mid-word fragments (must not match) and regex characters.
const QUERIES: [&str; 10] = [
    "storm",
    "election",
    "SUMMIT",
    "flood report",
    "mark",
    "arket",
    "port",
    "s.orm",
    "(rally",
    "elect+",
];

fn taxonomy() -> Taxonomy {
    load_taxonomy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy")).unwrap()
}

fn subset(pool: &'static [&'static str]) -> impl Strategy<Value = Vec<String>> {
    proptest::sample::subsequence(pool, 0..=pool.len())
        .prop_map(|v| v.into_iter().map(str::to_owned).collect())
}

fn opt<T: std::fmt::Debug + Clone + 'static>(
    s: impl Strategy<Value = T> + 'static,
) -> BoxedStrategy<Option<T>> {
    prop_oneof![1 => Just(None), 2 => s.prop_map(Some)].boxed()
}

#[derive(Debug, Clone)]
struct Raw {
    kind: u8,
    cat: u8,
    tags: Vec<String>,
    country: Option<&'static str>,
    with_state: bool,
    city: Option<&'static str>,
    scope: Option<u8>,
    lang: &'static str,
    source: (u8, u8),
    people: Vec<String>,
    orgs: Vec<String>,
    tickers: Vec<String>,
    market: (u8, Option<u8>),
    sentiment: Option<i8>,
    importance: u8,
    cluster: Option<u8>,
    minutes: u32,
    image: bool,
    geo: Option<(i32, i32, u8)>,
    event: (u8, u8),
    title: (u8, u8),
}

#[allow(clippy::too_many_lines)] // one field per line
fn raw_item() -> impl Strategy<Value = Raw> {
    let a = (
        prop_oneof![6 => Just(0u8), 2 => Just(1u8), 2 => Just(2u8)],
        0u8..5,
        subset(&["a", "b", "c"]),
        opt(proptest::sample::select(
            &["GB", "FR", "US", "IN", "JP"][..],
        )),
        any::<bool>(),
        opt(proptest::sample::select(&["London", "PARIS", "Delhi"][..])),
        opt(0u8..3),
        proptest::sample::select(&["en", "fr", "de"][..]),
    );
    let b = (
        (0u8..3, 1u8..=5),
        subset(&["Alice Smith", "Bob Jones"]),
        subset(&["UN", "NATO"]),
        subset(&["AAPL", "MSFT"]),
        (0u8..2, opt(0u8..2)),
        opt(-10i8..=10),
        0u8..=10,
        opt(0u8..2),
    );
    let c = (
        0u32..(30 * 24 * 60),
        any::<bool>(),
        opt((-600i32..=600, -1700i32..=1700, 0u8..4)),
        (0u8..3, 0u8..=10),
        (0u8..6, 0u8..6),
    );
    (a, b, c).prop_map(|(a, b, c)| Raw {
        kind: a.0,
        cat: a.1,
        tags: a.2,
        country: a.3,
        with_state: a.4,
        city: a.5,
        scope: a.6,
        lang: a.7,
        source: b.0,
        people: b.1,
        orgs: b.2,
        tickers: b.3,
        market: b.4,
        sentiment: b.5,
        importance: b.6,
        cluster: b.7,
        minutes: c.0,
        image: c.1,
        geo: c.2,
        event: c.3,
        title: c.4,
    })
}

fn build(tax: &Taxonomy, r: &Raw, n: usize) -> Item {
    let item_type = [ItemType::News, ItemType::Event, ItemType::Quote][r.kind as usize];
    let (category, subcategory) = [
        (None, None),
        (Some("politics"), None),
        (Some("politics"), Some("election")),
        (Some("economy-business"), None),
        (Some("sport"), None),
    ][r.cat as usize];
    let mut region = r
        .country
        .and_then(|c| tax.region_for_country(c))
        .unwrap_or_default();
    if r.country == Some("GB") && r.with_state {
        region.state = Some(SubdivisionCode::parse("GB-ENG").unwrap());
    }
    region.city = r.city.map(str::to_owned);
    let published_at = BASE
        + time::Duration::minutes(i64::from(r.minutes))
        + time::Duration::milliseconds((n % 997) as i64);
    let geo = r
        .geo
        .map(|(lat, lon, _)| GeoPoint::new(f64::from(lat) / 10.0, f64::from(lon) / 10.0).unwrap());
    let precision = r.geo.map(|(_, _, p)| {
        [
            GeoPrecision::Exact,
            GeoPrecision::City,
            GeoPrecision::State,
            GeoPrecision::Country,
        ][p as usize]
    });
    let event = (item_type == ItemType::Event).then(|| EventData {
        kind: EventKind::parse(["earthquake", "flood", "ship-ais"][r.event.0 as usize]).unwrap(),
        severity: Severity::new(f32::from(r.event.1) / 10.0).unwrap(),
        native_severity: None,
        status: EventStatus::Active,
        starts_at: None,
        ends_at: None,
        geometry: None,
    });
    let market = (item_type == ItemType::Quote).then(|| MarketData {
        symbol: Symbol::parse(["AAPL", "TSLA"][r.market.0 as usize]).unwrap(),
        exchange: r.market.1.map(|e| ["XNAS", "NYSE"][e as usize].to_owned()),
        price: 100.0,
        change: None,
        change_pct: None,
        volume: None,
        currency: None,
        market_state: None,
    });
    let title = format!(
        "{} {} report {n}",
        WORDS[r.title.0 as usize], WORDS[r.title.1 as usize]
    );
    Item {
        id: Ulid::generate(),
        item_type,
        summary: n
            .is_multiple_of(3)
            .then(|| format!("Background on the {}", WORDS[(n / 3) % WORDS.len()])),
        title,
        url: Some(Url::parse(&format!("https://news.example/{n}")).unwrap()),
        image_url: r
            .image
            .then(|| Url::parse("https://img.example/x.jpg").unwrap()),
        source: SourceRef {
            id: SourceId::parse(&format!("s{}", r.source.0)).unwrap(),
            name: "S".into(),
            domain: None,
            country: None,
            reliability_tier: ReliabilityTier::new(r.source.1).unwrap(),
        },
        published_at,
        ingested_at: BASE,
        updated_at: BASE,
        language: LanguageCode::parse(r.lang).unwrap(),
        translations: vec![],
        category: category.map(|c| CategoryId::parse(c).unwrap()),
        subcategory: subcategory.map(|c| CategoryId::parse(c).unwrap()),
        tags: r.tags.iter().map(|t| Tag::parse(t).unwrap()).collect(),
        region,
        scope: r
            .scope
            .map(|s| [GeoScope::Local, GeoScope::National, GeoScope::International][s as usize]),
        geo,
        geo_precision: precision,
        event,
        entities: Entities {
            people: r.people.clone(),
            orgs: r.orgs.clone(),
            places: vec![],
            tickers: r
                .tickers
                .iter()
                .map(|t| Symbol::parse(t).unwrap())
                .collect(),
        },
        sentiment: r
            .sentiment
            .map(|s| Sentiment::new(f32::from(s) / 10.0).unwrap()),
        importance: Importance::new(f32::from(r.importance) / 10.0).unwrap(),
        cluster_id: r
            .cluster
            .map(|c| Ulid::from_string(CLUSTERS[c as usize]).unwrap()),
        market,
        classification: ClassificationMeta::default(),
        extra: serde_json::Value::Null,
    }
}

fn some_of(pool: &'static [&'static str]) -> BoxedStrategy<Vec<String>> {
    prop_oneof![
        9 => Just(Vec::new()),
        1 => proptest::sample::subsequence(pool, 1..=pool.len().min(3)).prop_map(|v| v.into_iter().map(str::to_owned).collect()),
    ]
    .boxed()
}

fn sometimes<T: std::fmt::Debug + Clone + 'static>(
    s: impl Strategy<Value = T> + 'static,
) -> BoxedStrategy<Option<T>> {
    prop_oneof![12 => Just(None), 1 => s.prop_map(Some)].boxed()
}

fn time_str(minutes: u32) -> String {
    (BASE + time::Duration::minutes(i64::from(minutes)))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

#[allow(clippy::too_many_lines)] // one field per line
fn filter() -> impl Strategy<Value = Filter> {
    let a = (
        some_of(&["news", "event", "quote"]),
        some_of(&[
            "politics",
            "election",
            "economy-business",
            "sport",
            "technology",
        ]),
        some_of(&["election"]),
        some_of(&["a", "b", "c", "z"]),
        some_of(&["a", "b"]),
        some_of(&["europe", "asia", "americas", "oceania"]),
        some_of(&[
            "northern-europe",
            "western-europe",
            "southern-asia",
            "northern-america",
            "eastern-asia",
        ]),
        some_of(&["GB", "FR", "US", "IN", "JP", "DE"]),
    );
    let b = (
        some_of(&["GB-ENG", "US-CA"]),
        some_of(&["london", "Paris", "Tokyo"]),
        some_of(&["EU", "G7", "ASEAN"]),
        some_of(&["local", "national", "international"]),
        some_of(&["en", "fr", "de", "ja"]),
        some_of(&["s0", "s1", "s2", "s9"]),
        sometimes(1u8..=5),
        some_of(&["alice smith", "NATO", "aapl", "Nobody"]),
    );
    let c = (
        some_of(&["Bob Jones", "alice smith"]),
        some_of(&["un", "NATO"]),
        some_of(&["AAPL", "MSFT", "TSLA"]),
        some_of(&["xnas", "NYSE"]),
        sometimes(proptest::sample::select(&QUERIES[..]).prop_map(str::to_owned)),
        sometimes((-10i8..=10).prop_map(|v| f32::from(v) / 10.0)),
        sometimes((-10i8..=10).prop_map(|v| f32::from(v) / 10.0)),
        sometimes((0u8..=10).prop_map(|v| f32::from(v) / 10.0)),
    );
    let d = (
        sometimes(proptest::sample::select(&CLUSTERS[..]).prop_map(str::to_owned)),
        sometimes((0u32..43_200).prop_map(time_str)),
        sometimes((0u32..43_200).prop_map(time_str)),
        sometimes(any::<bool>()),
        sometimes((-1800i32..1800, -900i32..900, 0i32..1800, 0i32..900)),
        sometimes((-600i32..600, -1700i32..1700, 100u32..4000)),
        sometimes(any::<bool>()),
        some_of(&["exact", "city", "state", "country"]),
    );
    let e = (
        some_of(&["earthquake", "flood", "ship-ais", "wildfire"]),
        sometimes((0u8..=10).prop_map(|v| f32::from(v) / 10.0)),
        some_of(&["politics", "election", "sport"]),
        some_of(&["s0", "s1"]),
        some_of(&["GB", "US", "IN"]),
        some_of(&["quakes", "strong", "gb-politics"]),
        some_of(&["earthquake", "flood", "flight"]),
    );
    (a, b, c, d, e).prop_map(|(a, b, c, d, e)| Filter {
        item_type: a.0,
        category: a.1,
        subcategory: a.2,
        tags: a.3,
        tags_all: a.4,
        continent: a.5,
        subregion: a.6,
        country: a.7,
        state: b.0,
        city: b.1,
        bloc: b.2,
        scope: b.3,
        lang: b.4,
        source: b.5,
        source_tier_max: b.6,
        entity: b.7,
        person: c.0,
        org: c.1,
        ticker: c.2,
        exchange: c.3,
        q: c.4,
        sentiment_min: c.5,
        sentiment_max: c.6,
        importance_min: c.7,
        cluster_id: d.0,
        from: d.1,
        to: d.2,
        has_image: d.3,
        bbox: d.4.map(|(lon, lat, w, h)| {
            let (lon, lat) = (f64::from(lon) / 10.0, f64::from(lat) / 10.0);
            vec![
                lon,
                lat,
                (lon + f64::from(w) / 10.0).min(180.0),
                (lat + f64::from(h) / 10.0).min(90.0),
            ]
        }),
        near: d.5.map(|(lat, lon, r)| NearSpec {
            lat: f64::from(lat) / 10.0,
            lon: f64::from(lon) / 10.0,
            radius_km: f64::from(r),
        }),
        has_geo: d.6,
        geo_precision: d.7,
        event_kind: e.0,
        severity_min: e.1,
        exclude_category: e.2,
        exclude_source: e.3,
        exclude_country: e.4,
        layer: e.5,
        exclude_event_kind: e.6,
    })
}

/// Layers used by the `layer` field: each expands to its own filter, OR-ed together.
fn layers() -> LayerFilters {
    let quakes = Filter {
        item_type: vec!["event".into()],
        event_kind: vec!["earthquake".into()],
        ..Filter::default()
    };
    let strong = Filter {
        severity_min: Some(0.5),
        ..Filter::default()
    };
    let gb_politics = Filter {
        country: vec!["GB".into()],
        category: vec!["politics".into()],
        ..Filter::default()
    };
    LayerFilters::new([
        ("quakes".to_owned(), quakes),
        ("strong".to_owned(), strong),
        ("gb-politics".to_owned(), gb_politics),
    ])
}

/// Items within 0.5% of a `near` radius are ambiguous between haversine implementations.
fn near_is_ambiguous(items: &[Item], v: &ValidFilter) -> bool {
    v.near.is_some_and(|n| {
        items.iter().filter_map(|i| i.geo).any(|g| {
            let d = g.distance_km(n.center);
            (d - n.radius_km).abs() <= n.radius_km * 0.005
        })
    })
}

#[test]
#[allow(clippy::too_many_lines)] // setup + one property
fn matcher_sql_and_meilisearch_agree() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    // Containers are dropped at the end of the test; their async drop needs the runtime context.
    let _guard = rt.enter();
    let tax = Arc::new(taxonomy());
    let (pg, meili) =
        rt.block_on(async { tokio::join!(TestPostgres::start(), TestMeili::start()) });
    let (pg, meili) = (pg.unwrap(), meili.unwrap());

    let mut runner = TestRunner::deterministic();
    let raws = proptest::collection::vec(raw_item(), ITEMS)
        .new_tree(&mut runner)
        .unwrap()
        .current();
    let items: Vec<Item> = raws
        .iter()
        .enumerate()
        .map(|(n, r)| build(&tax, r, n))
        .collect();
    for item in &items {
        item.validate().unwrap();
    }

    let pool = rt.block_on(async {
        let pool = wireroom_storage::connect_lazy(&wireroom_config::DatabaseConfig {
            url: Secret::new(pg.url().parse().unwrap()),
            max_connections: 8,
            min_connections: 0,
            acquire_timeout: HumanDuration::new(Duration::from_secs(10)),
            run_migrations: true,
        })
        .unwrap();
        wireroom_storage::migrate(&pool).await.unwrap();
        sync_taxonomy(&pool, &tax).await.unwrap();
        for item in &items {
            upsert_item(
                &pool,
                item.clone(),
                &[format!("test:{}", item.id)],
                &OutboxMessage {
                    subject: "items.test".into(),
                },
            )
            .await
            .unwrap();
        }
        pool
    });
    let search = MeiliSearch::new(&MeilisearchConfig {
        url: meili.url().parse().unwrap(),
        api_key: Some(Secret::new(MEILI_TEST_KEY.into())),
        index: "items".into(),
    })
    .unwrap();
    rt.block_on(async {
        search.ensure_ready().await.unwrap();
        search.upsert(&items).await.unwrap();
        assert_eq!(search.stats().await.unwrap().documents, ITEMS);
    });

    let now = OffsetDateTime::now_utc();
    let checked = std::sync::atomic::AtomicU32::new(0);
    let nonempty = std::sync::atomic::AtomicU32::new(0);
    let mut runner = TestRunner::new(Config {
        cases: FILTER_CASES,
        failure_persistence: None,
        ..Config::default()
    });
    let layers = layers();
    let result = runner.run(&filter(), |f| {
        let Ok(valid) = f.validate_with_layers(&tax, &layers, FilterLimits::default(), now) else {
            return Err(TestCaseError::reject("invalid filter"));
        };
        if near_is_ambiguous(&items, &valid) {
            return Err(TestCaseError::reject("near radius boundary"));
        }
        let expected: BTreeSet<Ulid> = items
            .iter()
            .filter(|i| valid.matches(i))
            .map(|i| i.id)
            .collect();
        let sql: BTreeSet<Ulid> = rt
            .block_on(matching_ids(&pool, &valid, 10_000))
            .unwrap()
            .into_iter()
            .collect();
        prop_assert_eq!(&sql, &expected, "SQL disagrees with matcher for {:?}", f);
        if valid.q.is_none() {
            let page = rt
                .block_on(search.search(&SearchRequest {
                    filter: &valid,
                    sort: SearchSort::PublishedDesc,
                    offset: 0,
                    limit: 1000,
                }))
                .map_err(|e| {
                    TestCaseError::fail(format!("meili error {e} for {:?}", valid.to_meili()))
                })?;
            let meili: BTreeSet<Ulid> = page.ids.into_iter().collect();
            prop_assert_eq!(
                &meili,
                &expected,
                "Meilisearch disagrees with matcher for {:?} -> {:?}",
                f,
                valid.to_meili()
            );
        }
        checked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if !expected.is_empty() {
            nonempty.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(())
    });
    result.unwrap();
    let (checked, nonempty) = (checked.into_inner(), nonempty.into_inner());
    assert!(
        checked >= FILTER_CASES / 2,
        "too many rejected cases: {checked}"
    );
    assert!(
        nonempty >= checked / 4,
        "filters too selective to be meaningful: {nonempty}/{checked}"
    );
    eprintln!("checked {checked} filters ({nonempty} non-empty) against {ITEMS} items");
}
