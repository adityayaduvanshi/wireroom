//! Re-enrichment of stored items (after rules, dictionaries or the gazetteer changed).

use time::OffsetDateTime;
use wireroom_core::{Item, RawItem, RawLocation, Region, SourceDefaults, SourceSnapshot};

use crate::pipeline::{Enriched, Pipeline, PipelineError};

/// Rebuilds the raw input of a stored item. `snapshot` is the source's current definition; for a
/// source that no longer exists, the stored source reference with its country as default region
/// is used.
pub fn raw_from_stored(item: &Item, snapshot: Option<SourceSnapshot>) -> RawItem {
    let source = snapshot.unwrap_or_else(|| SourceSnapshot {
        reference: item.source.clone(),
        defaults: SourceDefaults {
            item_type: item.item_type,
            language: Some(item.language.clone()),
            region: Region {
                country: item.source.country.clone(),
                ..Region::default()
            },
            ..SourceDefaults::default()
        },
    });
    let guid = item
        .extra
        .get("guid")
        .and_then(|g| g.as_str())
        .map(str::to_owned);
    RawItem {
        source,
        guid,
        url: item.url.as_ref().map(ToString::to_string),
        title: item.title.clone(),
        summary: item.summary.clone(),
        image_url: item.image_url.as_ref().map(ToString::to_string),
        published_at: Some(item.published_at),
        updated_at: None,
        fetched_at: item.ingested_at,
        language: None,
        authors: Vec::new(),
        categories: item.tags.iter().map(|t| t.as_str().to_owned()).collect(),
        extra: item.extra.clone(),
        location: item
            .geo
            .filter(|_| item.geo_precision == Some(wireroom_core::GeoPrecision::Exact))
            .map(|point| RawLocation {
                point,
                country: item.region.country.as_ref().map(ToString::to_string),
            }),
        event: item.event.clone(),
        quote: None,
    }
}

/// Re-runs the pipeline on a stored item, keeping its identity and timestamps.
pub fn reenrich(
    pipeline: &Pipeline,
    item: &Item,
    snapshot: Option<SourceSnapshot>,
    now: OffsetDateTime,
) -> Result<Enriched, PipelineError> {
    let mut enriched = pipeline.run(raw_from_stored(item, snapshot), now)?;
    let fresh = &mut enriched.item;
    fresh.id = item.id;
    fresh.published_at = item.published_at;
    fresh.ingested_at = item.ingested_at;
    fresh.updated_at = now;
    fresh.translations.clone_from(&item.translations);
    fresh.event.clone_from(&item.event);
    fresh.market.clone_from(&item.market);
    if item.geo_precision == Some(wireroom_core::GeoPrecision::Exact) {
        // Coordinates from the source itself (events) are authoritative.
        fresh.geo = item.geo;
        fresh.geo_precision = item.geo_precision;
    }
    Ok(enriched)
}
