//! Story clustering and trending against a real Postgres.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::Duration;

use time::OffsetDateTime;
use ulid::Ulid;
use url::Url;
use wireroom_config::{ConfigLoader, Secret, load_taxonomy};
use wireroom_core::{
    ClassificationMeta, Entities, Importance, Item, ItemType, LanguageCode, ReliabilityTier,
    SourceId, SourceRef, Taxonomy,
};
use wireroom_filter::{Filter, FilterLimits};
use wireroom_storage::clusters::{ClusterParams, cluster_items, get_cluster};
use wireroom_storage::items::{OutboxMessage, UpsertOutcome, upsert_item_clustered};
use wireroom_storage::query::trending;
use wireroom_testkit::TestPostgres;

const PARAMS: ClusterParams = ClusterParams {
    window: Duration::from_hours(36),
    min_shared: 3,
    min_similarity: 0.34,
    boost: 0.25,
};

fn item(tax: &Taxonomy, source: &str, title: &str, minutes_ago: i64) -> Item {
    let at = OffsetDateTime::now_utc() - time::Duration::minutes(minutes_ago);
    Item {
        id: Ulid::generate(),
        item_type: ItemType::News,
        title: title.to_owned(),
        summary: None,
        url: Some(Url::parse(&format!("https://{source}.example/{}", Ulid::generate())).unwrap()),
        image_url: None,
        source: SourceRef {
            id: SourceId::parse(source).unwrap(),
            name: source.into(),
            domain: None,
            country: None,
            reliability_tier: ReliabilityTier::new(2).unwrap(),
        },
        published_at: at,
        ingested_at: at,
        updated_at: at,
        language: LanguageCode::parse("en").unwrap(),
        translations: vec![],
        category: None,
        subcategory: None,
        tags: vec![],
        region: tax.region_for_country("US").unwrap(),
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
        extra: serde_json::Value::Null,
    }
}

fn terms(words: &str) -> Vec<String> {
    words.split_whitespace().map(str::to_owned).collect()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario
async fn same_story_across_outlets_forms_one_trending_cluster() {
    let pg = TestPostgres::start().await.unwrap();
    let mut config = ConfigLoader::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config"),
        "development",
    )
    .load()
    .unwrap();
    config.database.url = Secret::new(pg.url().parse().unwrap());
    let pool = wireroom_storage::connect_lazy(&config.database).unwrap();
    wireroom_storage::migrate(&pool).await.unwrap();
    let tax = load_taxonomy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy"))
        .unwrap();
    let outbox = OutboxMessage {
        subject: "items.news".into(),
    };

    let store = |item: Item, t: Vec<String>| {
        let pool = pool.clone();
        let outbox = outbox.clone();
        async move {
            let keys = vec![format!("url:{}", item.url.as_ref().unwrap())];
            upsert_item_clustered(&pool, item, &keys, &t, &outbox, Some(&PARAMS))
                .await
                .unwrap()
        }
    };

    // Three outlets, same story, different headlines; one unrelated story.
    let (_, a) = store(
        item(
            &tax,
            "outlet-a",
            "Senate passes stopgap bill to avert shutdown",
            90,
        ),
        terms("senate pass stopgap bill avert shutdown @donald trump"),
    )
    .await;
    assert!(a.cluster_id.is_none(), "nothing to join yet");
    let (_, b) = store(
        item(
            &tax,
            "outlet-b",
            "Shutdown averted as Senate passes funding bill",
            30,
        ),
        terms("shutdown avert senate pass funding bill"),
    )
    .await;
    let cluster = b.cluster_id.expect("joins the first story");
    assert!(f32::from(b.importance) > 0.5, "coverage boost");
    let (_, c) = store(
        item(
            &tax,
            "outlet-c",
            "Trump signs bill, averting government shutdown",
            10,
        ),
        terms("trump sign bill avert government shutdown @donald trump"),
    )
    .await;
    assert_eq!(c.cluster_id, Some(cluster));
    let (_, other) = store(
        item(&tax, "outlet-d", "Heavy snow closes mountain roads", 5),
        terms("heavy snow close mountain road"),
    )
    .await;
    assert_eq!(other.cluster_id, None);

    // The first item was pulled into the cluster too.
    let row = get_cluster(&pool, cluster).await.unwrap().unwrap();
    assert_eq!((row.item_count, row.source_count), (3, 3));
    let members: Vec<Ulid> = cluster_items(&pool, cluster, 10)
        .await
        .unwrap()
        .iter()
        .map(|i| i.id)
        .collect();
    assert!(members.contains(&a.id) && members.contains(&b.id) && members.contains(&c.id));

    // Re-delivering an item is not a change (cluster and boosted importance are kept).
    let mut again = c.clone();
    again.cluster_id = None;
    again.importance = Importance::new(0.5).unwrap();
    let keys = vec![format!("url:{}", c.url.as_ref().unwrap())];
    let (outcome, _) = upsert_item_clustered(&pool, again, &keys, &[], &outbox, Some(&PARAMS))
        .await
        .unwrap();
    assert_eq!(outcome, UpsertOutcome::Unchanged);

    // Trending: the cluster ranks, filtered like any query.
    let all = Filter::default()
        .validate(&tax, FilterLimits::default(), OffsetDateTime::now_utc())
        .unwrap();
    let ranked = trending(&pool, &all, 24, 3, 10).await.unwrap();
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].cluster.id, cluster);
    assert_eq!((ranked[0].items, ranked[0].sources), (3, 3));
    assert!(ranked[0].score > 0.0);
    let elsewhere = Filter {
        country: vec!["FR".into()],
        ..Filter::default()
    }
    .validate(&tax, FilterLimits::default(), OffsetDateTime::now_utc())
    .unwrap();
    assert!(
        trending(&pool, &elsewhere, 24, 3, 10)
            .await
            .unwrap()
            .is_empty()
    );
}
