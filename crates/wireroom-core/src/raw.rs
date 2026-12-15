//! [`RawItem`]: what a source adapter produced, before enrichment.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::codes::{CategoryId, LanguageCode, Tag};
use crate::geo::{GeoPoint, GeoScope};
use crate::item::{EventData, ItemType, Region, SourceRef};
use crate::quote::Quote;

/// Per-source defaults applied by the enricher when nothing more specific is known.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDefaults {
    /// Item type of everything this source produces.
    #[serde(default = "default_item_type")]
    pub item_type: ItemType,
    /// Expected language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<LanguageCode>,
    /// Default category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<CategoryId>,
    /// Default subcategory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcategory: Option<CategoryId>,
    /// Default geographic attribution (usually just `country`).
    #[serde(default, skip_serializing_if = "Region::is_empty")]
    pub region: Region,
    /// Default scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<GeoScope>,
    /// Tags added to every item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
}

fn default_item_type() -> ItemType {
    ItemType::News
}

impl Default for SourceDefaults {
    fn default() -> Self {
        Self {
            item_type: ItemType::News,
            language: None,
            category: None,
            subcategory: None,
            region: Region::default(),
            scope: None,
            tags: Vec::new(),
        }
    }
}

/// The source as it was configured when the item was fetched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceSnapshot {
    /// Reference copied into the final item.
    #[serde(flatten)]
    pub reference: SourceRef,
    /// Defaults for enrichment.
    #[serde(default)]
    pub defaults: SourceDefaults,
}

/// Where a source says an item is (event adapters): exact coordinates, plus the country when the
/// source names it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawLocation {
    /// Coordinates given by the source.
    pub point: GeoPoint,
    /// ISO 3166-1 alpha-2 country, as given (unvalidated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
}

/// An item exactly as a source adapter produced it. Field values are untrusted and unnormalized;
/// the enricher validates and normalizes them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawItem {
    /// Producing source.
    pub source: SourceSnapshot,
    /// Source-provided unique id (RSS `guid`, Atom `id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guid: Option<String>,
    /// Link as published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Title (may contain HTML entities).
    pub title: String,
    /// Description / summary (may contain HTML).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Lead image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    /// Publication time, if the source gave a parseable one.
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub published_at: Option<OffsetDateTime>,
    /// Last update time, if given.
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub updated_at: Option<OffsetDateTime>,
    /// When the adapter fetched it.
    #[serde(with = "time::serde::rfc3339")]
    pub fetched_at: OffsetDateTime,
    /// Language declared by the source document (unvalidated, e.g. `en-GB`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Authors as given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// Source categories / keywords as given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    /// Adapter-specific extras.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub extra: serde_json::Value,
    /// Source coordinates (event adapters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<RawLocation>,
    /// Event data (event adapters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<EventData>,
    /// A price observation (market adapters): takes the quote fast path, not the item pipeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<Quote>,
}

impl RawItem {
    /// Stable identity of this item within its source: the GUID when present, else the URL,
    /// else the title. Used for bus de-duplication and seen-GUID tracking.
    pub fn identity(&self) -> String {
        let key = self
            .guid
            .as_deref()
            .filter(|g| !g.trim().is_empty())
            .map(|g| format!("guid:{}", g.trim()))
            .or_else(|| {
                self.url
                    .as_deref()
                    .filter(|u| !u.trim().is_empty())
                    .map(|u| format!("url:{}", u.trim()))
            })
            .unwrap_or_else(|| format!("title:{}", self.title.trim()));
        if let Some(q) = &self.quote {
            // Every observation is distinct.
            return format!(
                "{}|quote:{}@{}",
                self.source.reference.id,
                q.market.symbol,
                q.ts.unix_timestamp_nanos()
            );
        }
        // Events are revised in place (magnitude, alert level, position): each revision is a
        // distinct message, so it is not dropped as a duplicate.
        match (&self.event, self.updated_at) {
            (Some(_), Some(updated)) => format!(
                "{}|{key}@{}",
                self.source.reference.id,
                updated.unix_timestamp()
            ),
            _ => format!("{}|{key}", self.source.reference.id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ReliabilityTier, SourceId};

    fn raw(guid: Option<&str>, url: Option<&str>) -> RawItem {
        RawItem {
            source: SourceSnapshot {
                reference: SourceRef {
                    id: SourceId::parse("bbc-world").unwrap(),
                    name: "BBC".into(),
                    domain: None,
                    country: None,
                    reliability_tier: ReliabilityTier::default(),
                },
                defaults: SourceDefaults::default(),
            },
            guid: guid.map(Into::into),
            url: url.map(Into::into),
            title: "Title".into(),
            summary: None,
            image_url: None,
            published_at: None,
            updated_at: None,
            fetched_at: OffsetDateTime::UNIX_EPOCH,
            language: None,
            authors: vec![],
            categories: vec![],
            extra: serde_json::Value::Null,
            location: None,
            event: None,
            quote: None,
        }
    }

    #[test]
    fn identity_prefers_guid_then_url_then_title() {
        assert_eq!(raw(Some(" g1 "), Some("u")).identity(), "bbc-world|guid:g1");
        assert_eq!(
            raw(Some(""), Some("https://x")).identity(),
            "bbc-world|url:https://x"
        );
        assert_eq!(raw(None, None).identity(), "bbc-world|title:Title");
    }

    #[test]
    fn json_round_trip() {
        let item = raw(Some("g"), None);
        let json = serde_json::to_string(&item).unwrap();
        assert_eq!(serde_json::from_str::<RawItem>(&json).unwrap(), item);
    }
}
