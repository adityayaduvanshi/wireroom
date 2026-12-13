//! Wireroom domain model.
//!
//! This crate holds the types every other Wireroom crate shares: the unified [`Item`], validated code
//! newtypes, geographic primitives and the taxonomy model. It performs no I/O.

pub mod codes;
pub mod geo;
pub mod item;
pub mod raw;
pub mod scores;
pub mod taxonomy;

pub use codes::{
    BlocId, CategoryId, CodeError, ContinentId, CountryCode, CurrencyCode, GeonameId, IptcCode,
    LanguageCode, M49Code, SourceId, SubdivisionCode, SubregionId, Symbol, Tag,
};
pub use geo::{GeoError, GeoPoint, GeoPrecision, GeoScope, Geometry, Position};
pub use item::{
    ClassificationMeta, ClassifiedField, Entities, EventData, EventKind, EventStatus, Item,
    ItemError, ItemType, MarketData, MarketState, NativeSeverity, Provenance, ProvenanceSource,
    Region, SourceRef, Translation,
};
pub use raw::{RawItem, RawLocation, SourceDefaults, SourceSnapshot};
pub use scores::{Confidence, Importance, RangeError, ReliabilityTier, Sentiment, Severity};
pub use taxonomy::{
    Bloc, Category, Continent, Country, Language, Subregion, Taxonomy, TaxonomyData, TaxonomyError,
    TaxonomyIssue,
};
