//! The flattened search document stored in Meilisearch.

use serde::{Deserialize, Serialize};
use wireroom_core::Item;

/// Meilisearch `_geo` value.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeoField {
    /// Latitude.
    pub lat: f64,
    /// Longitude.
    pub lng: f64,
}

/// One item as indexed. Field names match `wireroom_filter::meili::attrs`; string values used
/// for case-insensitive matching are lowercased here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct SearchDocument {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub item_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subcategory: Option<String>,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subregion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub language: String,
    pub source_id: String,
    pub source_tier: u8,
    pub people: Vec<String>,
    pub orgs: Vec<String>,
    pub places: Vec<String>,
    pub entity_tickers: Vec<String>,
    pub tickers: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exchange: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sentiment: Option<f32>,
    pub importance: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cluster_id: Option<String>,
    pub published_at_ms: i64,
    pub has_image: bool,
    pub has_geo: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geo_precision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<f32>,
    #[serde(rename = "_geo", skip_serializing_if = "Option::is_none")]
    pub geo: Option<GeoField>,
}

fn enum_str<T: Serialize>(value: Option<&T>) -> Option<String> {
    value
        .and_then(|v| serde_json::to_value(v).ok())
        .and_then(|v| v.as_str().map(str::to_owned))
}

fn lower(values: &[String]) -> Vec<String> {
    values.iter().map(|v| v.to_lowercase()).collect()
}

impl From<&Item> for SearchDocument {
    fn from(item: &Item) -> Self {
        let r = &item.region;
        let mut tickers: Vec<String> = item
            .entities
            .tickers
            .iter()
            .map(|t| t.as_str().to_owned())
            .collect();
        if let Some(m) = &item.market
            && !tickers.iter().any(|t| t == m.symbol.as_str())
        {
            tickers.push(m.symbol.as_str().to_owned());
        }
        let ms = item
            .published_at
            .unix_timestamp_nanos()
            .div_euclid(1_000_000);
        Self {
            id: item.id.to_string(),
            title: item.title.clone(),
            summary: item.summary.clone(),
            item_type: item.item_type.as_str().to_owned(),
            category: item.category.as_ref().map(ToString::to_string),
            subcategory: item.subcategory.as_ref().map(ToString::to_string),
            tags: item.tags.iter().map(|t| t.as_str().to_owned()).collect(),
            continent: r.continent.as_ref().map(ToString::to_string),
            subregion: r.subregion.as_ref().map(ToString::to_string),
            country: r.country.as_ref().map(ToString::to_string),
            state: r.state.as_ref().map(ToString::to_string),
            city: r.city.as_ref().map(|c| c.to_lowercase()),
            scope: enum_str(item.scope.as_ref()),
            language: item.language.as_str().to_owned(),
            source_id: item.source.id.as_str().to_owned(),
            source_tier: item.source.reliability_tier.get(),
            people: lower(&item.entities.people),
            orgs: lower(&item.entities.orgs),
            places: lower(&item.entities.places),
            entity_tickers: item
                .entities
                .tickers
                .iter()
                .map(|t| t.as_str().to_lowercase())
                .collect(),
            tickers,
            exchange: item
                .market
                .as_ref()
                .and_then(|m| m.exchange.as_ref())
                .map(|e| e.to_lowercase()),
            sentiment: item.sentiment.map(f32::from),
            importance: f32::from(item.importance),
            cluster_id: item.cluster_id.map(|c| c.to_string()),
            published_at_ms: i64::try_from(ms).unwrap_or(i64::MAX),
            has_image: item.image_url.is_some(),
            has_geo: item.geo.is_some(),
            geo_precision: enum_str(item.geo_precision.as_ref()),
            event_kind: item.event.as_ref().map(|e| e.kind.as_str().to_owned()),
            severity: item.event.as_ref().map(|e| f32::from(e.severity)),
            geo: item.geo.map(|g| GeoField {
                lat: g.lat(),
                lng: g.lon(),
            }),
        }
    }
}
