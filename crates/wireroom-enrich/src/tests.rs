//! Pipeline tests against the repository taxonomy.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use time::OffsetDateTime;
use time::macros::datetime;
use wireroom_config::{EnricherConfig, HumanDuration, LanguageDetectionConfig, load_taxonomy};
use wireroom_core::{
    CategoryId, ClassifiedField, CountryCode, GeoScope, ItemType, ProvenanceSource, RawItem,
    Region, ReliabilityTier, SourceDefaults, SourceId, SourceRef, SourceSnapshot, Taxonomy,
};

use crate::Pipeline;

fn taxonomy() -> Arc<Taxonomy> {
    static TAX: OnceLock<Arc<Taxonomy>> = OnceLock::new();
    Arc::clone(TAX.get_or_init(|| {
        Arc::new(
            load_taxonomy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy"))
                .unwrap(),
        )
    }))
}

fn pipeline() -> &'static Pipeline {
    static P: OnceLock<Pipeline> = OnceLock::new();
    P.get_or_init(|| {
        let d = HumanDuration::new(std::time::Duration::from_secs(1));
        let cfg = EnricherConfig {
            consumer: "t".into(),
            concurrency: 1,
            max_deliver: 1,
            ack_wait: d,
            retry_delay: d,
            outbox_batch: 1,
            outbox_interval: d,
            summary_max_chars: 120,
            language: LanguageDetectionConfig {
                min_confidence: 0.5,
                expected_language_weight: 20.0,
            },
            rules_dir: "rules".into(),
            importance: wireroom_config::ImportanceConfig::default(),
            clustering: wireroom_config::ClusteringConfig::default(),
        };
        let tax = taxonomy();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy");
        let rules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/rules");
        let knowledge = crate::Knowledge::load(&dir, &rules, &tax).unwrap();
        Pipeline::standard(tax, &cfg, knowledge)
    })
}

fn raw(title: &str, summary: Option<&str>, defaults: SourceDefaults) -> RawItem {
    RawItem {
        source: SourceSnapshot {
            reference: SourceRef {
                id: SourceId::parse("test-source").unwrap(),
                name: "Test".into(),
                domain: Some("news.example".into()),
                country: defaults.region.country.clone(),
                reliability_tier: ReliabilityTier::new(2).unwrap(),
            },
            defaults,
        },
        guid: Some("g-1".into()),
        url: Some("https://news.example/a?utm_source=rss&id=1#x".into()),
        title: title.into(),
        summary: summary.map(Into::into),
        image_url: Some("javascript:alert(1)".into()),
        published_at: Some(datetime!(2026-12-10 09:30 UTC)),
        updated_at: None,
        fetched_at: datetime!(2026-12-10 09:31 UTC),
        language: None,
        authors: vec!["A. Reporter".into()],
        categories: vec!["World".into(), "  ".into(), "Climate  Change".into()],
        extra: serde_json::Value::Null,
        location: None,
        event: None,
        quote: None,
    }
}

fn gb_politics() -> SourceDefaults {
    SourceDefaults {
        item_type: ItemType::News,
        language: Some("en".parse().unwrap()),
        category: Some(CategoryId::parse("politics").unwrap()),
        subcategory: None,
        region: Region {
            country: Some(CountryCode::parse("GB").unwrap()),
            ..Region::default()
        },
        scope: Some(GeoScope::International),
        tags: vec![],
    }
}

const NOW: OffsetDateTime = datetime!(2026-12-10 10:00 UTC);

#[test]
fn enriches_english_item_with_source_defaults() {
    let enriched = pipeline()
        .run(
            raw(
                "Parliament passes &quot;historic&quot; budget after <b>long</b> debate",
                Some("<p>Lawmakers approved the annual budget on Thursday after a long debate in the chamber, with the opposition voting against the measure.</p>"),
                gb_politics(),
            ),
            NOW,
        )
        .unwrap();
    let item = &enriched.item;
    assert_eq!(
        item.title,
        "Parliament passes \"historic\" budget after long debate"
    );
    assert!(item.summary.as_ref().unwrap().chars().count() <= 120);
    assert_eq!(
        item.url.as_ref().unwrap().as_str(),
        "https://news.example/a?id=1"
    );
    assert!(item.image_url.is_none(), "unsafe image URL dropped");
    assert_eq!(item.language.as_str(), "en");
    assert_eq!(
        item.classification
            .get(ClassifiedField::Language)
            .unwrap()
            .source,
        ProvenanceSource::Ml
    );
    assert_eq!(item.category.as_ref().unwrap().as_str(), "politics");
    assert_eq!(item.region.continent.as_ref().unwrap().as_str(), "europe");
    assert_eq!(
        item.region.subregion.as_ref().unwrap().as_str(),
        "northern-europe"
    );
    assert_eq!(
        item.tags
            .iter()
            .map(wireroom_core::Tag::as_str)
            .collect::<Vec<_>>(),
        vec!["world", "climate change"]
    );
    // 0.4 × tier-2 factor 0.8 + 0.25 × politics 0.8 (no entities, no named place).
    assert!(
        (f32::from(item.importance) - 0.52).abs() < 1e-4,
        "{:?}",
        item.importance
    );
    assert_eq!(item.extra["guid"], "g-1");
    // Placed near the UK centroid (55.4, -3.4), jittered, deterministic.
    let geo = item.geo.unwrap();
    assert!(
        (geo.lat() - 55.4).abs() <= 0.35 && (geo.lon() + 3.4).abs() <= 0.35,
        "{geo:?}"
    );
    assert_eq!(
        item.geo_precision,
        Some(wireroom_core::GeoPrecision::Country)
    );
    assert_eq!(
        item.classification
            .get(ClassifiedField::Geo)
            .unwrap()
            .source,
        ProvenanceSource::SourceDefault
    );
    let again = pipeline()
        .run(raw("Parliament passes budget", None, gb_politics()), NOW)
        .unwrap();
    assert_eq!(again.item.geo, item.geo, "same URL, same jitter");
    assert_eq!(enriched.keys.len(), 2);
    assert!(
        enriched.keys[0].starts_with("url:") && enriched.keys[1].starts_with("guid:test-source:")
    );
}

#[test]
fn detects_other_languages() {
    let cases = [
        (
            "La Bundesregierung",
            "Die Bundesregierung hat am Donnerstag einen neuen Haushalt für das kommende Jahr beschlossen.",
            "de",
        ),
        (
            "El Gobierno",
            "El Gobierno aprobó el jueves los presupuestos generales del Estado para el próximo año.",
            "es",
        ),
        ("政府", "政府は木曜日、来年度の予算案を閣議決定した。", "ja"),
        (
            "Правительство",
            "Правительство в четверг утвердило проект федерального бюджета на следующий год.",
            "ru",
        ),
        (
            "सरकार",
            "सरकार ने गुरुवार को अगले वर्ष के लिए बजट को मंजूरी दे दी।",
            "hi",
        ),
        (
            "الحكومة",
            "وافقت الحكومة يوم الخميس على مشروع الموازنة العامة للعام المقبل.",
            "ar",
        ),
    ];
    for (title, summary, expected) in cases {
        let item = pipeline()
            .run(raw(title, Some(summary), SourceDefaults::default()), NOW)
            .unwrap()
            .item;
        assert_eq!(item.language.as_str(), expected, "{summary}");
    }
}

#[test]
fn subcategory_default_implies_top_level_and_aliases_resolve() {
    let mut defaults = gb_politics();
    defaults.category = Some(CategoryId::parse("technology").unwrap()); // alias of science-technology
    let item = pipeline()
        .run(raw("Quarterly update published", None, defaults), NOW)
        .unwrap()
        .item;
    assert_eq!(
        item.category.as_ref().unwrap().as_str(),
        "science-technology"
    );
    assert!(item.subcategory.is_none());

    let mut defaults = gb_politics();
    defaults.category = Some(CategoryId::parse("election").unwrap());
    let item = pipeline()
        .run(raw("Voters head to the polls today", None, defaults), NOW)
        .unwrap()
        .item;
    assert_eq!(item.category.as_ref().unwrap().as_str(), "politics");
    assert_eq!(item.subcategory.as_ref().unwrap().as_str(), "election");
}

#[test]
fn rejects_empty_titles_and_fixes_future_dates() {
    let err = pipeline()
        .run(raw("  <br/> ", None, gb_politics()), NOW)
        .unwrap_err();
    assert_eq!(err.stage, "normalize");

    let mut future = raw("Results announced in the capital", None, gb_politics());
    future.published_at = Some(datetime!(2030-01-01 00:00 UTC));
    let item = pipeline().run(future, NOW).unwrap().item;
    assert_eq!(
        item.published_at,
        datetime!(2026-12-10 09:31 UTC),
        "falls back to fetch time"
    );
    assert!(item.extra.get("published_at_reported").is_some());
}

#[test]
fn falls_back_to_title_key_without_url_or_guid() {
    let mut r = raw("Unlinked bulletin from the agency", None, gb_politics());
    r.url = None;
    r.guid = None;
    let enriched = pipeline().run(r, NOW).unwrap();
    assert_eq!(enriched.keys.len(), 1);
    assert!(enriched.keys[0].starts_with("title:test-source:"));
}

#[test]
fn stage_order_is_stable() {
    assert_eq!(
        pipeline().stage_names(),
        vec![
            "normalize",
            "dedupe_keys",
            "language",
            "source_defaults",
            "geo",
            "categories",
            "entities",
            "sentiment",
            "importance",
            "key_terms"
        ]
    );
}

#[test]
fn expected_language_prior_fixes_short_name_heavy_headlines() {
    let mut defaults = gb_politics();
    defaults.region = Region {
        country: Some(CountryCode::parse("CZ").unwrap()),
        ..Region::default()
    };
    for title in [
        "Three people die in fire at retirement home in Rýmařov",
        "Two dead after fire causes partial collapse of retirement apartment building",
        "A cat instead of a child: Sundance to screen Czech feature film",
        "Magnitude-5.3 earthquake jolts Sarangani, Davao Occidental",
    ] {
        let item = pipeline()
            .run(raw(title, None, defaults.clone()), NOW)
            .unwrap()
            .item;
        assert_eq!(item.language.as_str(), "en", "{title}");
    }
}

#[test]
fn clearly_different_language_still_wins_over_the_prior() {
    let mut defaults = gb_politics();
    defaults.language = Some("ko".parse().unwrap());
    let item = pipeline()
        .run(
            raw(
                "財政赤字に苦しむベルギー、首相辞任…緊縮案合意できず",
                None,
                defaults,
            ),
            NOW,
        )
        .unwrap()
        .item;
    assert_eq!(item.language.as_str(), "ja");
}

#[test]
fn places_story_where_the_headline_says() {
    let enriched = pipeline()
        .run(
            raw(
                "Earthquake shakes Istanbul as residents flee buildings",
                None,
                gb_politics(),
            ),
            NOW,
        )
        .unwrap();
    let item = &enriched.item;
    assert_eq!(item.region.country.as_ref().unwrap().as_str(), "TR");
    assert_eq!(item.region.city.as_deref(), Some("Istanbul"));
    assert_eq!(item.geo_precision, Some(wireroom_core::GeoPrecision::City));
    assert_eq!(
        item.scope,
        Some(GeoScope::International),
        "UK source, Turkish story"
    );
    let p = item.classification.get(ClassifiedField::Region).unwrap();
    assert_eq!(p.source, ProvenanceSource::Gazetteer);
    assert!(p.detail.as_deref().unwrap().contains("Istanbul"));
    let geo = item.geo.unwrap();
    assert!(
        (geo.lat() - 41.0).abs() < 0.2 && (geo.lon() - 28.95).abs() < 0.2,
        "{geo:?}"
    );
}

fn classify(title: &str, summary: Option<&str>) -> wireroom_core::Item {
    pipeline()
        .run(raw(title, summary, SourceDefaults::default()), NOW)
        .unwrap()
        .item
}

#[test]
fn rules_assign_categories_in_many_languages() {
    let cases = [
        (
            "Liverpool striker scores twice as Premier League leaders win",
            "sport",
        ),
        (
            "Earthquake of magnitude 6.1 shakes western Turkey",
            "disaster",
        ),
        (
            "Inflation eases as central bank holds interest rates",
            "economy-business",
        ),
        (
            "Polizei nimmt Verdächtige nach Messerangriff fest",
            "crime-law",
        ),
        (
            "Elecciones presidenciales: así votaron los ciudadanos",
            "politics",
        ),
        ("Ракетный удар по Харькову: есть погибшие", "conflict"),
        ("Hujan lebat dan banjir melanda Jakarta", "disaster"),
        (
            "Le gouvernement présente son projet de loi sur les retraites",
            "politics",
        ),
    ];
    for (title, expected) in cases {
        let item = classify(title, None);
        assert_eq!(
            item.category
                .as_ref()
                .map(wireroom_core::CategoryId::as_str),
            Some(expected),
            "{title}"
        );
        assert_eq!(
            item.classification
                .get(ClassifiedField::Category)
                .unwrap()
                .source,
            ProvenanceSource::Rule,
            "{title}"
        );
    }
    let election = classify("Voters queue at polling stations in tight election", None);
    assert_eq!(
        election
            .subcategory
            .as_ref()
            .map(wireroom_core::CategoryId::as_str),
        Some("election")
    );
    // No clear signal: no category is invented.
    assert!(
        classify("Things to know this morning", None)
            .category
            .is_none()
    );
}

#[test]
fn entities_sentiment_terms_and_importance() {
    let item = classify(
        "Putin and Zelensky agree holiday ceasefire after UN talks",
        Some("Shares of Rheinmetall and Lockheed Martin fell as investors weighed the deal."),
    );
    assert!(item.entities.people.contains(&"Vladimir Putin".to_owned()));
    assert!(
        item.entities
            .people
            .contains(&"Volodymyr Zelenskyy".to_owned())
    );
    assert!(item.entities.orgs.contains(&"United Nations".to_owned()));
    let tickers: Vec<&str> = item
        .entities
        .tickers
        .iter()
        .map(wireroom_core::Symbol::as_str)
        .collect();
    assert_eq!(tickers, vec!["RHM", "LMT"]);
    assert!(item.sentiment.is_some());
    // An apple is fruit, not the company (proper-noun matching).
    assert_eq!(
        classify("Eat an apple a day, doctors say", None)
            .entities
            .tickers,
        [] as [wireroom_core::Symbol; 0]
    );

    let grim = classify("Flood kills dozens, thousands injured", None);
    assert!(f32::from(grim.sentiment.unwrap()) < -0.5);

    let enriched = pipeline()
        .run(
            raw(
                "Trump signs bill to avert government shutdown",
                None,
                SourceDefaults::default(),
            ),
            NOW,
        )
        .unwrap();
    assert!(
        enriched.terms.contains(&"shutdown".to_owned()),
        "{:?}",
        enriched.terms
    );
    assert!(
        enriched.terms.contains(&"@donald trump".to_owned()),
        "{:?}",
        enriched.terms
    );
    assert!(!enriched.terms.contains(&"to".to_owned()));
}

fn event_raw(lat: f64, lon: f64, country: Option<&str>, severity: f32) -> RawItem {
    let defaults = SourceDefaults {
        item_type: ItemType::Event,
        language: Some("en".parse().unwrap()),
        category: Some(CategoryId::parse("disaster").unwrap()),
        subcategory: Some(CategoryId::parse("disaster-disaster").unwrap()),
        region: Region::default(),
        scope: None,
        tags: vec![],
    };
    let mut r = raw(
        "M 6.1 - 120 km E of Hachinohe, Japan",
        Some("Magnitude 6.1 (mww), depth 35 km."),
        defaults,
    );
    r.guid = Some("usgs:us7000abcd".into());
    r.url = Some("https://earthquake.usgs.gov/earthquakes/eventpage/us7000abcd".into());
    r.image_url = None;
    r.location = Some(wireroom_core::RawLocation {
        point: wireroom_core::GeoPoint::new(lat, lon).unwrap(),
        country: country.map(Into::into),
    });
    r.event = Some(wireroom_core::EventData {
        kind: wireroom_core::EventKind::Earthquake,
        severity: wireroom_core::Severity::clamped(severity),
        native_severity: None,
        status: wireroom_core::EventStatus::Closed,
        starts_at: None,
        ends_at: None,
        geometry: None,
    });
    r
}

#[test]
fn events_keep_source_coordinates_and_get_a_region() {
    // Offshore Honshu: reverse geocoded to Japan.
    let e = pipeline()
        .run(event_raw(40.5, 142.0, None, 0.7), NOW)
        .unwrap();
    let item = &e.item;
    assert_eq!(item.item_type, ItemType::Event);
    assert_eq!(item.geo_precision, Some(wireroom_core::GeoPrecision::Exact));
    assert!(
        (item.geo.unwrap().lat() - 40.5).abs() < 1e-9,
        "coordinates untouched"
    );
    assert_eq!(
        item.region.country.as_ref().map(CountryCode::as_str),
        Some("JP")
    );
    assert_eq!(
        item.region
            .continent
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some("asia")
    );
    let prov = item.classification.get(ClassifiedField::Region).unwrap();
    assert_eq!(prov.source, ProvenanceSource::Gazetteer);
    assert!(
        prov.detail.as_deref().unwrap().starts_with("nearest city"),
        "{prov:?}"
    );
    // Severity drives importance; no sentiment or story terms for events.
    assert!(
        f32::from(item.importance) > 0.6,
        "{}",
        f32::from(item.importance)
    );
    assert!(item.sentiment.is_none());
    assert_eq!(e.terms.len(), 0);
    assert_eq!(e.keys.len(), 1, "keyed by the event id only: {:?}", e.keys);
    assert!(e.keys[0].starts_with("guid:"));
    assert!(item.event.is_some());

    // A country named by the source wins; open ocean gets coordinates only.
    let given = pipeline()
        .run(event_raw(40.5, 142.0, Some("US"), 0.2), NOW)
        .unwrap();
    assert_eq!(
        given.item.region.country.as_ref().map(CountryCode::as_str),
        Some("US")
    );
    let ocean = pipeline()
        .run(event_raw(-30.0, -140.0, None, 0.2), NOW)
        .unwrap();
    assert!(ocean.item.region.country.is_none());
    assert!(ocean.item.geo.is_some());
}
