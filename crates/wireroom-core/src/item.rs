//! The unified [`Item`] model (API v1).

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use ulid::Ulid;
use url::Url;

use crate::codes::{
    CategoryId, CodeError, ContinentId, CountryCode, CurrencyCode, GeonameId, LanguageCode,
    SourceId, SubdivisionCode, SubregionId, Symbol, Tag,
};
use crate::geo::{GeoPoint, GeoPrecision, GeoScope, Geometry};
use crate::scores::{Confidence, Importance, ReliabilityTier, Sentiment, Severity};

/// Maximum title length in characters.
pub const MAX_TITLE_CHARS: usize = 1_000;
/// Maximum summary length in characters (short excerpts only, never full articles).
pub const MAX_SUMMARY_CHARS: usize = 2_000;

/// Kind of content an item represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum ItemType {
    /// News article / headline.
    News,
    /// Equity quote.
    Quote,
    /// Crypto asset price.
    Crypto,
    /// Foreign-exchange rate.
    Forex,
    /// Commodity price.
    Commodity,
    /// Market index level.
    Index,
    /// Weather observation / forecast.
    Weather,
    /// Social / community post.
    Social,
    /// World event (earthquake, wildfire, alert, flight, ...).
    Event,
}

impl ItemType {
    /// All variants, in declaration order.
    pub const ALL: [Self; 9] = [
        Self::News,
        Self::Quote,
        Self::Crypto,
        Self::Forex,
        Self::Commodity,
        Self::Index,
        Self::Weather,
        Self::Social,
        Self::Event,
    ];

    /// Stable string form, as used in JSON and bus subjects.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::News => "news",
            Self::Quote => "quote",
            Self::Crypto => "crypto",
            Self::Forex => "forex",
            Self::Commodity => "commodity",
            Self::Index => "index",
            Self::Weather => "weather",
            Self::Social => "social",
            Self::Event => "event",
        }
    }

    /// Whether items of this type carry [`MarketData`].
    pub fn is_market(self) -> bool {
        matches!(
            self,
            Self::Quote | Self::Crypto | Self::Forex | Self::Commodity | Self::Index
        )
    }
}

impl fmt::Display for ItemType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemType {
    type Err = CodeError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|t| t.as_str() == s)
            .ok_or(CodeError {
                kind: "item type",
                value: s,
                reason: "unknown item type",
            })
    }
}

/// Kind of world event. Known kinds have dedicated variants; any other slug is `Other`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum EventKind {
    /// Earthquake.
    Earthquake,
    /// Wildfire / active fire.
    Wildfire,
    /// Flood.
    Flood,
    /// Tropical cyclone / hurricane / typhoon.
    Cyclone,
    /// Volcanic activity.
    Volcano,
    /// Drought.
    Drought,
    /// Severe-weather alert.
    SevereWeather,
    /// Aircraft position.
    Flight,
    /// Internet / power / service outage.
    Outage,
    /// Any other kind defined in configuration (a kebab-case slug).
    Other(String),
}

impl EventKind {
    const KNOWN: [(&'static str, Self); 9] = [
        ("earthquake", Self::Earthquake),
        ("wildfire", Self::Wildfire),
        ("flood", Self::Flood),
        ("cyclone", Self::Cyclone),
        ("volcano", Self::Volcano),
        ("drought", Self::Drought),
        ("severe-weather", Self::SevereWeather),
        ("flight", Self::Flight),
        ("outage", Self::Outage),
    ];

    /// Parses a kind; unknown values must be valid slugs and become [`EventKind::Other`].
    pub fn parse(value: &str) -> Result<Self, CodeError> {
        let id = CategoryId::parse(value).map_err(|e| CodeError {
            kind: "event kind",
            ..e
        })?;
        Ok(Self::KNOWN
            .iter()
            .find(|(name, _)| *name == id.as_str())
            .map_or_else(|| Self::Other(id.into()), |(_, kind)| kind.clone()))
    }

    /// Stable string form.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Other(s) => s,
            known => Self::KNOWN
                .iter()
                .find(|(_, k)| k == known)
                .map_or("other", |(name, _)| name),
        }
    }
}

impl TryFrom<String> for EventKind {
    type Error = CodeError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<EventKind> for String {
    fn from(value: EventKind) -> Self {
        value.as_str().to_owned()
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle state of an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum EventStatus {
    /// Ongoing / currently in effect.
    Active,
    /// Ended or expired.
    Closed,
    /// Withdrawn by the issuer.
    Cancelled,
    /// Source did not say.
    Unknown,
}

/// A source-native severity measure (e.g. magnitude 6.1, alert level "red").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct NativeSeverity {
    /// Numeric value, when the source provides one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// Unit or scale (e.g. `Mw`, `gdacs_alert`, `nws_severity`).
    pub unit: String,
    /// Textual level, when the scale is categorical (e.g. `red`, `extreme`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Event-specific data for [`ItemType::Event`] items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct EventData {
    /// Event kind.
    pub kind: EventKind,
    /// Normalized severity, `0..=1`, comparable across kinds.
    pub severity: Severity,
    /// Source-native severity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_severity: Option<NativeSeverity>,
    /// Lifecycle status.
    pub status: EventStatus,
    /// When the event started / alert takes effect.
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub starts_at: Option<OffsetDateTime>,
    /// When the event ended / alert expires.
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub ends_at: Option<OffsetDateTime>,
    /// Footprint (point, track or polygon).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<Geometry>,
}

/// Session state of the market a quote comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum MarketState {
    /// Pre-market session.
    Pre,
    /// Regular trading session.
    Open,
    /// After-hours session.
    Post,
    /// Closed.
    Closed,
    /// 24/7 market (crypto).
    Continuous,
    /// Unknown.
    Unknown,
}

/// Market data for quote-like items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MarketData {
    /// Symbol / ticker.
    pub symbol: Symbol,
    /// Exchange identifier (MIC or short name, e.g. `XNAS`, `LSE`, `binance`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchange: Option<String>,
    /// Last price.
    pub price: f64,
    /// Absolute change vs. previous close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<f64>,
    /// Percentage change vs. previous close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_pct: Option<f64>,
    /// Traded volume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    /// Quote currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<CurrencyCode>,
    /// Market session state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_state: Option<MarketState>,
}

/// Reference to the source an item came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SourceRef {
    /// Source id.
    pub id: SourceId,
    /// Display name.
    pub name: String,
    /// Publisher domain (e.g. `bbc.co.uk`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// Publisher home country.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<CountryCode>,
    /// Reliability tier.
    pub reliability_tier: ReliabilityTier,
}

/// A translated title / summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Translation {
    /// Target language.
    pub lang: LanguageCode,
    /// Translated title.
    pub title: String,
    /// Translated summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// Geographic attribution of an item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Region {
    /// Continent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continent: Option<ContinentId>,
    /// UN M49 sub-region or intermediate region (most specific known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subregion: Option<SubregionId>,
    /// Country.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<CountryCode>,
    /// ISO 3166-2 subdivision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<SubdivisionCode>,
    /// City name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    /// GeoNames id of the most specific place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geoname_id: Option<GeonameId>,
}

impl Region {
    /// Whether no field is set.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Named entities mentioned in an item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Entities {
    /// People.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<String>,
    /// Organizations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orgs: Vec<String>,
    /// Places (free text, as mentioned).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<String>,
    /// Market tickers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tickers: Vec<Symbol>,
}

/// Which pipeline stage produced a field value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum ProvenanceSource {
    /// Taken from the source definition defaults or the source's own data.
    SourceDefault,
    /// Keyword / regex rule.
    Rule,
    /// Gazetteer match.
    Gazetteer,
    /// Entity dictionary match.
    Dictionary,
    /// Machine-learning model.
    Ml,
}

/// Enriched fields whose provenance is tracked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum ClassifiedField {
    /// `language`
    Language,
    /// `category`
    Category,
    /// `subcategory`
    Subcategory,
    /// `tags`
    Tags,
    /// `region`
    Region,
    /// `scope`
    Scope,
    /// `geo`
    Geo,
    /// `entities`
    Entities,
    /// `sentiment`
    Sentiment,
    /// `importance`
    Importance,
    /// `cluster_id`
    Cluster,
}

/// Provenance of one field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Provenance {
    /// Producing stage.
    pub source: ProvenanceSource,
    /// Confidence of the value.
    pub confidence: Confidence,
    /// Optional detail (rule id, model name, matched alias, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Per-field provenance for debugging and quality measurement.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ClassificationMeta(pub BTreeMap<ClassifiedField, Provenance>);

impl ClassificationMeta {
    /// Records provenance for a field, keeping the existing entry if it has higher confidence.
    pub fn record(&mut self, field: ClassifiedField, provenance: Provenance) -> bool {
        match self.0.get(&field) {
            Some(existing) if existing.confidence >= provenance.confidence => false,
            _ => {
                self.0.insert(field, provenance);
                true
            }
        }
    }

    /// Provenance of a field, if recorded.
    pub fn get(&self, field: ClassifiedField) -> Option<&Provenance> {
        self.0.get(&field)
    }
}

/// The unified item. One schema for news, quotes, events and everything else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Item {
    /// Sortable unique id (ULID).
    #[cfg_attr(feature = "openapi", schema(value_type = String, example = "01JF0000000000000000000000"))]
    pub id: Ulid,
    /// Content type.
    pub item_type: ItemType,
    /// Headline.
    pub title: String,
    /// Short excerpt only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Canonical URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<Url>,
    /// Lead image URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<Url>,
    /// Source reference.
    pub source: SourceRef,
    /// Publication time (UTC).
    #[serde(with = "time::serde::rfc3339")]
    pub published_at: OffsetDateTime,
    /// First ingestion time (UTC).
    #[serde(with = "time::serde::rfc3339")]
    pub ingested_at: OffsetDateTime,
    /// Last update time (UTC).
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    /// Detected language.
    pub language: LanguageCode,
    /// Machine translations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub translations: Vec<Translation>,
    /// Top-level category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<CategoryId>,
    /// Subcategory (a descendant of `category`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcategory: Option<CategoryId>,
    /// Tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    /// Geographic attribution.
    #[serde(default)]
    pub region: Region,
    /// Geographic reach.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<GeoScope>,
    /// Map position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geo: Option<GeoPoint>,
    /// Precision of `geo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geo_precision: Option<GeoPrecision>,
    /// Event data (event items only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<EventData>,
    /// Named entities.
    #[serde(default)]
    pub entities: Entities,
    /// Sentiment polarity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sentiment: Option<Sentiment>,
    /// Importance score.
    pub importance: Importance,
    /// Story cluster (ULID).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>))]
    pub cluster_id: Option<Ulid>,
    /// Market data (market item types only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<MarketData>,
    /// Field provenance.
    #[serde(default)]
    pub classification: ClassificationMeta,
    /// Source-specific, schema-less extras.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub extra: serde_json::Value,
}

/// An [`Item`] violated a cross-field invariant.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid item field `{field}`: {reason}")]
pub struct ItemError {
    /// Offending field.
    pub field: &'static str,
    /// Why.
    pub reason: String,
}

impl ItemError {
    fn new(field: &'static str, reason: impl Into<String>) -> Self {
        Self {
            field,
            reason: reason.into(),
        }
    }
}

impl Item {
    /// Checks cross-field invariants that the type system cannot express.
    pub fn validate(&self) -> Result<(), ItemError> {
        let title_len = self.title.chars().count();
        if self.title.trim().is_empty() {
            return Err(ItemError::new("title", "must not be empty"));
        }
        if title_len > MAX_TITLE_CHARS {
            return Err(ItemError::new(
                "title",
                format!("longer than {MAX_TITLE_CHARS} characters"),
            ));
        }
        if let Some(summary) = &self.summary
            && summary.chars().count() > MAX_SUMMARY_CHARS
        {
            return Err(ItemError::new(
                "summary",
                format!("longer than {MAX_SUMMARY_CHARS} characters"),
            ));
        }
        if self.subcategory.is_some() && self.category.is_none() {
            return Err(ItemError::new("subcategory", "requires category"));
        }
        if let (Some(state), Some(country)) = (&self.region.state, &self.region.country)
            && state.as_str().get(..2) != Some(country.as_str())
        {
            return Err(ItemError::new(
                "region.state",
                "does not belong to region.country",
            ));
        }
        if self.geo.is_some() != self.geo_precision.is_some() {
            return Err(ItemError::new(
                "geo_precision",
                "must be set exactly when geo is set",
            ));
        }
        match (self.item_type, &self.event) {
            (ItemType::Event, None) => {
                return Err(ItemError::new("event", "required for event items"));
            }
            (t, Some(_)) if t != ItemType::Event => {
                return Err(ItemError::new("event", "only allowed for event items"));
            }
            (_, Some(event)) => {
                if let Some(geometry) = &event.geometry {
                    geometry
                        .validate()
                        .map_err(|e| ItemError::new("event.geometry", e.to_string()))?;
                }
                if let (Some(start), Some(end)) = (event.starts_at, event.ends_at)
                    && end < start
                {
                    return Err(ItemError::new("event.ends_at", "before starts_at"));
                }
            }
            _ => {}
        }
        if self.item_type.is_market() != self.market.is_some() {
            return Err(ItemError::new(
                "market",
                "required exactly for market item types",
            ));
        }
        if let Some(market) = &self.market
            && !market.price.is_finite()
        {
            return Err(ItemError::new("market.price", "must be finite"));
        }
        if self.updated_at < self.ingested_at {
            return Err(ItemError::new("updated_at", "before ingested_at"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::Position;
    use time::macros::datetime;

    fn provenance(source: ProvenanceSource, confidence: f32) -> Provenance {
        Provenance {
            source,
            confidence: Confidence::new(confidence).unwrap(),
            detail: None,
        }
    }

    pub(crate) fn sample_news() -> Item {
        let mut classification = ClassificationMeta::default();
        classification.record(
            ClassifiedField::Language,
            provenance(ProvenanceSource::Ml, 0.98),
        );
        classification.record(
            ClassifiedField::Category,
            Provenance {
                source: ProvenanceSource::Rule,
                confidence: Confidence::new(0.8).unwrap(),
                detail: Some("rule:politics-election".into()),
            },
        );
        Item {
            id: Ulid::from_string("01JF0000000000000000000000").unwrap(),
            item_type: ItemType::News,
            title: "Parliament passes budget".into(),
            summary: Some("Lawmakers approved the annual budget on Thursday.".into()),
            url: Some(Url::parse("https://www.bbc.co.uk/news/articles/abc123").unwrap()),
            image_url: None,
            source: SourceRef {
                id: SourceId::parse("bbc-world").unwrap(),
                name: "BBC News — World".into(),
                domain: Some("bbc.co.uk".into()),
                country: Some(CountryCode::parse("GB").unwrap()),
                reliability_tier: ReliabilityTier::new(1).unwrap(),
            },
            published_at: datetime!(2026-12-12 09:30:00 UTC),
            ingested_at: datetime!(2026-12-12 09:31:05 UTC),
            updated_at: datetime!(2026-12-12 09:31:05 UTC),
            language: LanguageCode::parse("en").unwrap(),
            translations: vec![],
            category: Some(CategoryId::parse("politics").unwrap()),
            subcategory: Some(CategoryId::parse("government").unwrap()),
            tags: vec![Tag::parse("budget").unwrap()],
            region: Region {
                continent: Some(ContinentId::parse("europe").unwrap()),
                subregion: Some(SubregionId::parse("northern-europe").unwrap()),
                country: Some(CountryCode::parse("GB").unwrap()),
                state: Some(SubdivisionCode::parse("GB-ENG").unwrap()),
                city: Some("London".into()),
                geoname_id: Some(GeonameId(2_643_743)),
            },
            scope: Some(GeoScope::National),
            geo: Some(GeoPoint::new(51.508_53, -0.125_74).unwrap()),
            geo_precision: Some(GeoPrecision::City),
            event: None,
            entities: Entities {
                orgs: vec!["Parliament".into()],
                ..Entities::default()
            },
            sentiment: Some(Sentiment::new(0.1).unwrap()),
            importance: Importance::new(0.62).unwrap(),
            cluster_id: None,
            market: None,
            classification,
            extra: serde_json::Value::Null,
        }
    }

    fn sample_event() -> Item {
        Item {
            item_type: ItemType::Event,
            title: "M 6.1 - 20 km SW of Example".into(),
            category: Some(CategoryId::parse("disaster").unwrap()),
            subcategory: None,
            tags: vec![],
            region: Region {
                country: Some(CountryCode::parse("JP").unwrap()),
                ..Region::default()
            },
            geo: Some(GeoPoint::new(35.0, 139.0).unwrap()),
            geo_precision: Some(GeoPrecision::Exact),
            event: Some(EventData {
                kind: EventKind::Earthquake,
                severity: Severity::new(0.7).unwrap(),
                native_severity: Some(NativeSeverity {
                    value: Some(6.1),
                    unit: "Mw".into(),
                    label: None,
                }),
                status: EventStatus::Active,
                starts_at: Some(datetime!(2026-12-12 08:00:00 UTC)),
                ends_at: None,
                geometry: Some(Geometry::Point(Position([139.0, 35.0]))),
            }),
            extra: serde_json::json!({"usgs_id": "us7000abcd"}),
            ..sample_news()
        }
    }

    #[test]
    fn news_json_is_stable() {
        let item = sample_news();
        item.validate().unwrap();
        insta::assert_json_snapshot!("item_news_v1", item);
    }

    #[test]
    fn event_json_is_stable() {
        let item = sample_event();
        item.validate().unwrap();
        insta::assert_json_snapshot!("item_event_v1", item);
    }

    #[test]
    fn json_round_trip() {
        for item in [sample_news(), sample_event()] {
            let json = serde_json::to_string(&item).unwrap();
            let back: Item = serde_json::from_str(&json).unwrap();
            assert_eq!(back, item);
        }
    }

    #[test]
    fn invariants_are_enforced() {
        let mut item = sample_news();
        item.title = "   ".into();
        assert_eq!(item.validate().unwrap_err().field, "title");

        let mut item = sample_news();
        item.category = None;
        assert_eq!(item.validate().unwrap_err().field, "subcategory");

        let mut item = sample_news();
        item.region.state = Some(SubdivisionCode::parse("FR-75").unwrap());
        assert_eq!(item.validate().unwrap_err().field, "region.state");

        let mut item = sample_news();
        item.geo_precision = None;
        assert_eq!(item.validate().unwrap_err().field, "geo_precision");

        let mut item = sample_news();
        item.item_type = ItemType::Event;
        assert_eq!(item.validate().unwrap_err().field, "event");

        let mut item = sample_news();
        item.item_type = ItemType::Quote;
        assert_eq!(item.validate().unwrap_err().field, "market");

        let mut item = sample_news();
        item.summary = Some("x".repeat(MAX_SUMMARY_CHARS + 1));
        assert_eq!(item.validate().unwrap_err().field, "summary");
    }

    #[test]
    fn event_kind_parsing() {
        assert_eq!(
            EventKind::parse("Earthquake").unwrap(),
            EventKind::Earthquake
        );
        assert_eq!(
            EventKind::parse("severe-weather").unwrap(),
            EventKind::SevereWeather
        );
        assert_eq!(
            EventKind::parse("ship-ais").unwrap(),
            EventKind::Other("ship-ais".into())
        );
        assert!(EventKind::parse("not valid").is_err());
        assert_eq!(
            serde_json::to_string(&EventKind::SevereWeather).unwrap(),
            "\"severe-weather\""
        );
    }

    #[test]
    fn item_type_parsing() {
        assert_eq!("NEWS".parse::<ItemType>().unwrap(), ItemType::News);
        assert!("article".parse::<ItemType>().is_err());
        assert!(ItemType::Crypto.is_market());
        assert!(!ItemType::Event.is_market());
    }

    #[test]
    fn classification_keeps_highest_confidence() {
        let mut meta = ClassificationMeta::default();
        assert!(meta.record(
            ClassifiedField::Category,
            provenance(ProvenanceSource::Rule, 0.6)
        ));
        assert!(!meta.record(
            ClassifiedField::Category,
            provenance(ProvenanceSource::SourceDefault, 0.5)
        ));
        assert!(meta.record(
            ClassifiedField::Category,
            provenance(ProvenanceSource::Ml, 0.9)
        ));
        assert_eq!(
            meta.get(ClassifiedField::Category).unwrap().source,
            ProvenanceSource::Ml
        );
    }
}

#[cfg(feature = "openapi")]
mod openapi {
    use utoipa::openapi::RefOr;
    use utoipa::openapi::schema::{ObjectBuilder, Schema, Type};

    impl utoipa::PartialSchema for super::EventKind {
        fn schema() -> RefOr<Schema> {
            ObjectBuilder::new()
                .schema_type(Type::String)
                .description(Some(
                    "earthquake, wildfire, flood, cyclone, volcano, drought, severe-weather, flight, outage, or a configured kebab-case kind",
                ))
                .into()
        }
    }

    impl utoipa::ToSchema for super::EventKind {}
}
