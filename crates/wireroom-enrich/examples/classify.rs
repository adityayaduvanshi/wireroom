//! Tuning aid for `config/rules/categories.yaml`: reads `language<TAB>title<TAB>summary` lines on
//! stdin, prints `category<TAB>title` (or `-` when uncategorized) and per-language coverage.
//!
//! `cargo run -p wireroom-enrich --example classify < sample.tsv`
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::Path;
use std::sync::Arc;

use time::OffsetDateTime;
use wireroom_config::{ConfigLoader, load_taxonomy};
use wireroom_core::{
    LanguageCode, RawItem, ReliabilityTier, SourceDefaults, SourceId, SourceRef, SourceSnapshot,
};
use wireroom_enrich::{Knowledge, Pipeline};

fn main() {
    let config_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let config = ConfigLoader::new(&config_dir, "development")
        .load()
        .expect("config");
    let taxonomy = Arc::new(load_taxonomy(&config.taxonomy.dir).expect("taxonomy"));
    let knowledge = Knowledge::load(&config.taxonomy.dir, &config.enricher.rules_dir, &taxonomy)
        .expect("knowledge");
    let pipeline = Pipeline::standard(Arc::clone(&taxonomy), &config.enricher, knowledge);
    let mut coverage: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let show = std::env::var("SHOW").unwrap_or_default();
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("stdin");
        let mut parts = line.split('\t');
        let lang = parts.next().unwrap_or("").to_owned();
        let title = parts.next().unwrap_or("").to_owned();
        let summary = parts.next().filter(|s| !s.is_empty()).map(str::to_owned);
        let raw = RawItem {
            source: SourceSnapshot {
                reference: SourceRef {
                    id: SourceId::parse("sample").unwrap(),
                    name: "sample".into(),
                    domain: None,
                    country: None,
                    reliability_tier: ReliabilityTier::new(2).unwrap(),
                },
                defaults: SourceDefaults {
                    language: LanguageCode::parse(&lang).ok(),
                    ..SourceDefaults::default()
                },
            },
            guid: None,
            url: None,
            title: title.clone(),
            summary,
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
        };
        let Ok(enriched) = pipeline.run(raw, OffsetDateTime::now_utc()) else {
            continue;
        };
        let cat = enriched.item.category.map(|c| c.to_string());
        let entry = coverage.entry(lang.clone()).or_default();
        entry.1 += 1;
        if cat.is_some() {
            entry.0 += 1;
        }
        if show.is_empty() || show == lang {
            println!("{}\t{lang}\t{title}", cat.as_deref().unwrap_or("-"));
        }
    }
    let (mut hit, mut all) = (0, 0);
    for (lang, (h, n)) in &coverage {
        hit += h;
        all += n;
        eprintln!(
            "{lang}: {:.0}% of {n}",
            f64::from(*h) * 100.0 / f64::from(*n)
        );
    }
    eprintln!(
        "TOTAL: {:.1}% of {all}",
        f64::from(hit) * 100.0 / f64::from(all)
    );
}
