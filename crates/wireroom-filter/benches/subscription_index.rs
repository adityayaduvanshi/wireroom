//! Fan-out matching with 100,000 subscriptions: inverted index vs. full scan.
#![allow(missing_docs, clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;
use std::path::Path;

use criterion::{Criterion, criterion_group, criterion_main};
use time::macros::datetime;
use wireroom_core::{
    CategoryId, ClassificationMeta, Entities, Importance, Item, ItemType, LanguageCode,
    ReliabilityTier, SourceId, SourceRef, Taxonomy,
};
use wireroom_filter::{Filter, FilterLimits, SubscriptionIndex};

const SUBSCRIPTIONS: usize = 100_000;

/// Small deterministic generator (no external RNG dependency).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap()
    }

    fn pick<'a, T>(&mut self, values: &'a [T]) -> &'a T {
        &values[self.next() % values.len()]
    }
}

const CATEGORIES: [&str; 6] = [
    "politics",
    "economy-business",
    "sport",
    "science-technology",
    "health",
    "disaster",
];

fn item(tax: &Taxonomy, rng: &mut Lcg, countries: &[String]) -> Item {
    let at = datetime!(2026-12-10 00:00 UTC);
    Item {
        id: ulid::Ulid::generate(),
        item_type: ItemType::News,
        title: "Headline".into(),
        summary: None,
        url: None,
        image_url: None,
        source: SourceRef {
            id: SourceId::parse("bench").unwrap(),
            name: "Bench".into(),
            domain: None,
            country: None,
            reliability_tier: ReliabilityTier::default(),
        },
        published_at: at,
        ingested_at: at,
        updated_at: at,
        language: LanguageCode::parse("en").unwrap(),
        translations: vec![],
        category: Some(CategoryId::parse(rng.pick(&CATEGORIES)).unwrap()),
        subcategory: None,
        tags: vec![],
        region: tax.region_for_country(rng.pick(countries)).unwrap(),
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

fn bench(c: &mut Criterion) {
    let tax = wireroom_config::load_taxonomy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy"),
    )
    .unwrap();
    let countries: Vec<String> = tax
        .data()
        .countries
        .iter()
        .map(|c| c.code.to_string())
        .collect();
    let blocs = ["EU", "G20", "ASEAN", "AU", "NATO"];
    let now = time::OffsetDateTime::now_utc();
    let mut rng = Lcg(42);
    let mut index = SubscriptionIndex::new();
    for i in 0..SUBSCRIPTIONS {
        let f = match rng.next() % 20 {
            0..=9 => Filter {
                country: vec![rng.pick(&countries).clone()],
                ..Filter::default()
            },
            10..=12 => Filter {
                bloc: vec![(*rng.pick(&blocs)).to_owned()],
                ..Filter::default()
            },
            13..=15 => Filter {
                category: vec![(*rng.pick(&CATEGORIES)).to_owned()],
                ..Filter::default()
            },
            16..=17 => Filter {
                country: vec![rng.pick(&countries).clone()],
                category: vec![(*rng.pick(&CATEGORIES)).to_owned()],
                ..Filter::default()
            },
            18 => Filter {
                item_type: vec!["news".into()],
                importance_min: Some(0.9),
                ..Filter::default()
            },
            _ => Filter {
                importance_min: Some(0.9),
                ..Filter::default()
            },
        };
        index.insert(i, f.validate(&tax, FilterLimits::default(), now).unwrap());
    }
    let items: Vec<Item> = (0..256).map(|_| item(&tax, &mut rng, &countries)).collect();

    let mut group = c.benchmark_group("fan_out_100k_subscriptions");
    group.sample_size(20);
    let mut n = 0usize;
    group.bench_function("inverted_index", |b| {
        b.iter(|| {
            n = (n + 1) % items.len();
            black_box(index.matching(black_box(&items[n])))
        });
    });
    group.bench_function("full_scan", |b| {
        b.iter(|| {
            n = (n + 1) % items.len();
            black_box(index.matching_scan(black_box(&items[n])))
        });
    });
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
