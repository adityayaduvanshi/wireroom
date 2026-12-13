//! [`Draft`]: an item under construction, passed through the stages.

use time::OffsetDateTime;
use url::Url;
use wireroom_core::{
    CategoryId, ClassificationMeta, Entities, EventData, GeoPoint, GeoPrecision, GeoScope,
    Importance, Item, ItemError, ItemType, LanguageCode, RawItem, Region, Sentiment, Tag,
};

/// Mutable state shared by the stages.
#[derive(Debug, Clone)]
pub struct Draft {
    /// The input, untouched.
    pub raw: RawItem,
    /// Item type.
    pub item_type: ItemType,
    /// Clean title.
    pub title: String,
    /// Clean, clamped summary.
    pub summary: Option<String>,
    /// Canonical URL.
    pub url: Option<Url>,
    /// Image URL.
    pub image_url: Option<Url>,
    /// Publication time (UTC).
    pub published_at: OffsetDateTime,
    /// Language.
    pub language: Option<LanguageCode>,
    /// Category.
    pub category: Option<CategoryId>,
    /// Subcategory.
    pub subcategory: Option<CategoryId>,
    /// Tags.
    pub tags: Vec<Tag>,
    /// Region.
    pub region: Region,
    /// Scope.
    pub scope: Option<GeoScope>,
    /// Map position.
    pub geo: Option<GeoPoint>,
    /// How precise `geo` is.
    pub geo_precision: Option<GeoPrecision>,
    /// Entities.
    pub entities: Entities,
    /// Sentiment.
    pub sentiment: Option<Sentiment>,
    /// Importance.
    pub importance: Importance,
    /// Provenance of enriched fields.
    pub classification: ClassificationMeta,
    /// Dedupe keys for storage.
    pub keys: Vec<String>,
    /// Key terms for near-duplicate clustering.
    pub terms: Vec<String>,
    /// Extras merged into `Item::extra`.
    pub extra: serde_json::Map<String, serde_json::Value>,
    /// Event data (event items).
    pub event: Option<EventData>,
}

impl Draft {
    /// Starts a draft from a raw item (no cleaning yet).
    pub fn new(raw: RawItem) -> Self {
        Self {
            item_type: raw.source.defaults.item_type,
            title: raw.title.clone(),
            summary: raw.summary.clone(),
            url: None,
            image_url: None,
            published_at: raw.published_at.unwrap_or(raw.fetched_at),
            language: None,
            category: None,
            subcategory: None,
            tags: Vec::new(),
            region: Region::default(),
            scope: None,
            geo: None,
            geo_precision: None,
            entities: Entities::default(),
            sentiment: None,
            importance: Importance::clamped(0.0),
            classification: ClassificationMeta::default(),
            keys: Vec::new(),
            terms: Vec::new(),
            extra: serde_json::Map::new(),
            event: raw.event.clone(),
            raw,
        }
    }

    /// Builds the final item. `now` becomes `ingested_at` and `updated_at`.
    pub fn into_item(self, now: OffsetDateTime) -> Result<Item, ItemError> {
        let language = self.language.ok_or(ItemError {
            field: "language",
            reason: "not determined".into(),
        })?;
        let mut extra = self.extra;
        if let serde_json::Value::Object(raw_extra) = self.raw.extra {
            for (k, v) in raw_extra {
                extra.entry(k).or_insert(v);
            }
        }
        let item = Item {
            id: ulid::Ulid::generate(),
            item_type: self.item_type,
            title: self.title,
            summary: self.summary,
            url: self.url,
            image_url: self.image_url,
            source: self.raw.source.reference,
            published_at: self.published_at,
            ingested_at: now,
            updated_at: now,
            language,
            translations: Vec::new(),
            category: self.category,
            subcategory: self.subcategory,
            tags: self.tags,
            region: self.region,
            scope: self.scope,
            geo: self.geo,
            geo_precision: self.geo_precision,
            event: self.event,
            entities: self.entities,
            sentiment: self.sentiment,
            importance: self.importance,
            cluster_id: None,
            market: None,
            classification: self.classification,
            extra: if extra.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::Object(extra)
            },
        };
        item.validate()?;
        Ok(item)
    }
}
