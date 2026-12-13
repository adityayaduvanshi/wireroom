//! `ValidFilter` → Meilisearch filter expression, and the attribute names of the search document.
//!
//! The full-text part (`q`) is passed to Meilisearch as the search query, not as a filter.

use std::fmt::Write as _;

use crate::matcher::floor_ms;
use crate::valid::ValidFilter;

/// Attribute names of the Meilisearch document (shared with `wireroom-search`).
#[allow(missing_docs)]
pub mod attrs {
    pub const ID: &str = "id";
    pub const TITLE: &str = "title";
    pub const SUMMARY: &str = "summary";
    pub const ITEM_TYPE: &str = "item_type";
    pub const CATEGORY: &str = "category";
    pub const SUBCATEGORY: &str = "subcategory";
    pub const TAGS: &str = "tags";
    pub const CONTINENT: &str = "continent";
    pub const SUBREGION: &str = "subregion";
    pub const COUNTRY: &str = "country";
    pub const STATE: &str = "state";
    /// Lowercased city.
    pub const CITY: &str = "city";
    pub const SCOPE: &str = "scope";
    pub const LANGUAGE: &str = "language";
    pub const SOURCE: &str = "source_id";
    pub const SOURCE_TIER: &str = "source_tier";
    /// Lowercased.
    pub const PEOPLE: &str = "people";
    /// Lowercased.
    pub const ORGS: &str = "orgs";
    /// Lowercased.
    pub const PLACES: &str = "places";
    /// Lowercased mentioned tickers (for `entity`).
    pub const ENTITY_TICKERS: &str = "entity_tickers";
    /// Mentioned tickers plus the quote's own symbol (uppercase).
    pub const TICKERS: &str = "tickers";
    /// Lowercased.
    pub const EXCHANGE: &str = "exchange";
    pub const SENTIMENT: &str = "sentiment";
    pub const IMPORTANCE: &str = "importance";
    pub const CLUSTER_ID: &str = "cluster_id";
    /// Milliseconds since the epoch.
    pub const PUBLISHED_AT_MS: &str = "published_at_ms";
    pub const HAS_IMAGE: &str = "has_image";
    pub const HAS_GEO: &str = "has_geo";
    pub const GEO_PRECISION: &str = "geo_precision";
    pub const EVENT_KIND: &str = "event_kind";
    pub const SEVERITY: &str = "severity";
    pub const GEO: &str = "_geo";

    /// Attributes usable in filters.
    pub const FILTERABLE: &[&str] = &[
        ITEM_TYPE,
        CATEGORY,
        SUBCATEGORY,
        TAGS,
        CONTINENT,
        SUBREGION,
        COUNTRY,
        STATE,
        CITY,
        SCOPE,
        LANGUAGE,
        SOURCE,
        SOURCE_TIER,
        PEOPLE,
        ORGS,
        PLACES,
        ENTITY_TICKERS,
        TICKERS,
        EXCHANGE,
        SENTIMENT,
        IMPORTANCE,
        CLUSTER_ID,
        PUBLISHED_AT_MS,
        HAS_IMAGE,
        HAS_GEO,
        GEO_PRECISION,
        EVENT_KIND,
        SEVERITY,
        GEO,
    ];
    /// Attributes usable for sorting.
    pub const SORTABLE: &[&str] = &[PUBLISHED_AT_MS, IMPORTANCE];
    /// Attributes searched by `q`, in priority order.
    pub const SEARCHABLE: &[&str] = &[TITLE, SUMMARY];
    /// Attributes offered by `/v1/facets` (API name → attribute).
    pub const FACETS: &[(&str, &str)] = &[
        ("type", ITEM_TYPE),
        ("category", CATEGORY),
        ("subcategory", SUBCATEGORY),
        ("tags", TAGS),
        ("continent", CONTINENT),
        ("subregion", SUBREGION),
        ("country", COUNTRY),
        ("state", STATE),
        ("scope", SCOPE),
        ("lang", LANGUAGE),
        ("source", SOURCE),
        ("geo_precision", GEO_PRECISION),
        ("event_kind", EVENT_KIND),
    ];
}

/// Quotes a string value for a Meilisearch filter.
pub fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if ch == '"' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn list<T: AsRef<str>>(values: &[T]) -> String {
    let quoted: Vec<String> = values.iter().map(|v| quote(v.as_ref())).collect();
    format!("[{}]", quoted.join(", "))
}

fn enum_list<T: serde::Serialize>(values: &[T]) -> String {
    let names: Vec<String> = values
        .iter()
        .filter_map(|v| serde_json::to_value(v).ok())
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    list(&names)
}

struct Expr(Vec<String>);

impl Expr {
    fn push(&mut self, clause: String) {
        self.0.push(clause);
    }

    fn any<T: AsRef<str>>(&mut self, attr: &str, values: &[T]) {
        if !values.is_empty() {
            self.push(format!("{attr} IN {}", list(values)));
        }
    }
}

impl ValidFilter {
    /// The filter expression, or `None` when there is no constraint besides `q`.
    #[allow(clippy::too_many_lines)] // one block per field, mirroring the matcher
    #[allow(clippy::wildcard_imports)] // the attribute constants read like the document fields
    pub fn to_meili(&self) -> Option<String> {
        use attrs::*;
        let mut e = Expr(Vec::new());
        if !self.item_types.is_empty() {
            e.push(format!("{ITEM_TYPE} IN {}", enum_list(&self.item_types)));
        }
        if !self.categories.is_empty() {
            let l = list(&self.categories);
            e.push(format!("({CATEGORY} IN {l} OR {SUBCATEGORY} IN {l})"));
        }
        e.any(SUBCATEGORY, &self.subcategories);
        e.any(TAGS, &self.tags_any);
        for tag in &self.tags_all {
            e.push(format!("{TAGS} = {}", quote(tag.as_str())));
        }
        e.any(CONTINENT, &self.continents);
        e.any(SUBREGION, &self.subregions);
        e.any(COUNTRY, &self.countries);
        if let Some(bloc) = &self.bloc_countries {
            e.push(format!("{COUNTRY} IN {}", list(bloc)));
        }
        e.any(STATE, &self.states);
        e.any(CITY, &self.cities);
        if !self.scopes.is_empty() {
            e.push(format!("{SCOPE} IN {}", enum_list(&self.scopes)));
        }
        e.any(LANGUAGE, &self.languages);
        e.any(SOURCE, &self.sources);
        if let Some(t) = self.source_tier_max {
            e.push(format!("{SOURCE_TIER} <= {t}"));
        }
        if !self.entities.is_empty() {
            let l = list(&self.entities);
            e.push(format!(
                "({PEOPLE} IN {l} OR {ORGS} IN {l} OR {PLACES} IN {l} OR {ENTITY_TICKERS} IN {l})"
            ));
        }
        e.any(PEOPLE, &self.people);
        e.any(ORGS, &self.orgs);
        e.any(TICKERS, &self.tickers);
        e.any(EXCHANGE, &self.exchanges);
        if let Some(m) = self.sentiment_min {
            e.push(format!("{SENTIMENT} >= {m}"));
        }
        if let Some(m) = self.sentiment_max {
            e.push(format!("{SENTIMENT} <= {m}"));
        }
        if let Some(m) = self.importance_min {
            e.push(format!("{IMPORTANCE} >= {m}"));
        }
        if let Some(id) = self.cluster_id {
            e.push(format!("{CLUSTER_ID} = {}", quote(&id.to_string())));
        }
        if let Some(f) = self.from {
            e.push(format!("{PUBLISHED_AT_MS} >= {}", floor_ms(f)));
        }
        if let Some(t) = self.to {
            e.push(format!("{PUBLISHED_AT_MS} < {}", floor_ms(t)));
        }
        if let Some(h) = self.has_image {
            e.push(format!("{HAS_IMAGE} = {h}"));
        }
        if let Some(h) = self.has_geo {
            e.push(format!("{HAS_GEO} = {h}"));
        }
        if let Some(b) = self.bbox {
            // Meilisearch takes the north-east corner first, then the south-west corner.
            e.push(format!(
                "_geoBoundingBox([{}, {}], [{}, {}])",
                b.max_lat, b.max_lon, b.min_lat, b.min_lon
            ));
        }
        if let Some(n) = self.near {
            let mut s = String::new();
            let _ = write!(
                s,
                "_geoRadius({}, {}, {})",
                n.center.lat(),
                n.center.lon(),
                n.radius_km * 1000.0
            );
            e.push(s);
        }
        if !self.geo_precisions.is_empty() {
            e.push(format!(
                "{GEO_PRECISION} IN {}",
                enum_list(&self.geo_precisions)
            ));
        }
        if !self.event_kinds.is_empty() {
            let kinds: Vec<&str> = self
                .event_kinds
                .iter()
                .map(wireroom_core::EventKind::as_str)
                .collect();
            e.push(format!("{EVENT_KIND} IN {}", list(&kinds)));
        }
        if let Some(m) = self.severity_min {
            e.push(format!("{SEVERITY} >= {m}"));
        }
        if !self.exclude_categories.is_empty() {
            let l = list(&self.exclude_categories);
            e.push(format!(
                "NOT {CATEGORY} IN {l} AND NOT {SUBCATEGORY} IN {l}"
            ));
        }
        if !self.exclude_sources.is_empty() {
            e.push(format!("NOT {SOURCE} IN {}", list(&self.exclude_sources)));
        }
        if !self.exclude_countries.is_empty() {
            e.push(format!(
                "NOT {COUNTRY} IN {}",
                list(&self.exclude_countries)
            ));
        }
        if !self.exclude_event_kinds.is_empty() {
            let kinds: Vec<&str> = self
                .exclude_event_kinds
                .iter()
                .map(wireroom_core::EventKind::as_str)
                .collect();
            e.push(format!("NOT {EVENT_KIND} IN {}", list(&kinds)));
        }
        if !self.layer_filters.is_empty() {
            // A layer without conditions matches everything, and so does the whole OR.
            let alternatives: Option<Vec<String>> = self
                .layer_filters
                .iter()
                .map(|layer| layer.to_meili().map(|x| format!("({x})")))
                .collect();
            if let Some(alternatives) = alternatives {
                e.push(format!("({})", alternatives.join(" OR ")));
            }
        }
        if e.0.is_empty() {
            None
        } else {
            Some(e.0.join(" AND "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw::Filter;

    #[test]
    fn quotes_and_escapes() {
        assert_eq!(quote(r#"a "b" \c"#), r#""a \"b\" \\c""#);
    }

    #[test]
    fn compiles_expected_expression() {
        let tax = crate::valid::tests_support::taxonomy();
        let f = Filter {
            country: vec!["GB".into()],
            category: vec!["politics".into()],
            tags_all: vec!["a\"b".into()],
            has_image: Some(true),
            q: Some("ignored here".into()),
            exclude_source: vec!["x".into()],
            ..Filter::default()
        };
        let v = f
            .validate(
                tax,
                crate::FilterLimits::default(),
                time::OffsetDateTime::now_utc(),
            )
            .unwrap();
        assert_eq!(
            v.to_meili().unwrap(),
            r#"(category IN ["politics"] OR subcategory IN ["politics"]) AND tags = "a\"b" AND country IN ["GB"] AND has_image = true AND NOT source_id IN ["x"]"#
        );
        assert!(ValidFilter::default().to_meili().is_none());
    }
}
