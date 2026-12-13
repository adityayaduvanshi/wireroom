//! Validation: turns a client [`Filter`] into a normalized [`ValidFilter`].

use std::collections::BTreeSet;
use std::str::FromStr;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use ulid::Ulid;
use wireroom_config::HumanDuration;
use wireroom_core::{
    CategoryId, ContinentId, CountryCode, EventKind, GeoPoint, GeoPrecision, GeoScope, ItemType,
    LanguageCode, SourceId, SubdivisionCode, SubregionId, Symbol, Tag, Taxonomy,
};

use crate::error::{FilterError, FilterIssue};
use crate::raw::Filter;

/// Validation limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterLimits {
    /// Values allowed in one list field.
    pub max_values_per_field: usize,
    /// Values allowed across all list fields.
    pub max_total_values: usize,
    /// Maximum length of `q` in characters.
    pub max_query_chars: usize,
}

impl Default for FilterLimits {
    fn default() -> Self {
        Self {
            max_values_per_field: 50,
            max_total_values: 200,
            max_query_chars: 256,
        }
    }
}

/// A geographic bounding box (inclusive). `min_lon <= max_lon` (no antimeridian crossing).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BBox {
    /// West edge.
    pub min_lon: f64,
    /// South edge.
    pub min_lat: f64,
    /// East edge.
    pub max_lon: f64,
    /// North edge.
    pub max_lat: f64,
}

impl BBox {
    /// Whether `p` lies inside (edges included).
    pub fn contains(&self, p: GeoPoint) -> bool {
        (self.min_lon..=self.max_lon).contains(&p.lon())
            && (self.min_lat..=self.max_lat).contains(&p.lat())
    }
}

/// A radius around a point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Near {
    /// Centre.
    pub center: GeoPoint,
    /// Radius in kilometres.
    pub radius_km: f64,
}

/// A validated, normalized filter. Lists are deduplicated and sorted; an empty list means "no
/// constraint". Aliases are resolved, blocs expanded to countries, sub-regions to their
/// intermediate regions, and relative times to absolute instants (millisecond precision).
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(missing_docs)] // fields mirror `Filter`, documented there
pub struct ValidFilter {
    pub item_types: Vec<ItemType>,
    pub categories: Vec<CategoryId>,
    pub subcategories: Vec<CategoryId>,
    pub tags_any: Vec<Tag>,
    pub tags_all: Vec<Tag>,
    pub continents: Vec<ContinentId>,
    pub subregions: Vec<SubregionId>,
    pub countries: Vec<CountryCode>,
    /// Union of member countries of the requested blocs (`None` = no bloc constraint).
    pub bloc_countries: Option<Vec<CountryCode>>,
    pub states: Vec<SubdivisionCode>,
    /// Lowercased.
    pub cities: Vec<String>,
    pub scopes: Vec<GeoScope>,
    pub languages: Vec<LanguageCode>,
    pub sources: Vec<SourceId>,
    pub source_tier_max: Option<u8>,
    /// Lowercased.
    pub entities: Vec<String>,
    /// Lowercased.
    pub people: Vec<String>,
    /// Lowercased.
    pub orgs: Vec<String>,
    pub tickers: Vec<Symbol>,
    /// Lowercased.
    pub exchanges: Vec<String>,
    /// Original query text.
    pub q: Option<String>,
    /// Lowercased whitespace-separated terms of `q`.
    pub q_terms: Vec<String>,
    pub sentiment_min: Option<f32>,
    pub sentiment_max: Option<f32>,
    pub importance_min: Option<f32>,
    pub cluster_id: Option<Ulid>,
    pub from: Option<OffsetDateTime>,
    pub to: Option<OffsetDateTime>,
    pub has_image: Option<bool>,
    pub bbox: Option<BBox>,
    pub near: Option<Near>,
    pub has_geo: Option<bool>,
    pub geo_precisions: Vec<GeoPrecision>,
    pub event_kinds: Vec<EventKind>,
    pub severity_min: Option<f32>,
    /// Requested layer ids (sorted).
    pub layers: Vec<String>,
    /// The layers' own filters, in the order of `layers`; an item must match at least one.
    pub layer_filters: Vec<ValidFilter>,
    pub exclude_categories: Vec<CategoryId>,
    pub exclude_sources: Vec<SourceId>,
    pub exclude_countries: Vec<CountryCode>,
    pub exclude_event_kinds: Vec<EventKind>,
}

struct Ctx<'a> {
    taxonomy: &'a Taxonomy,
    issues: Vec<FilterIssue>,
    total: usize,
    limits: FilterLimits,
}

fn sorted<T: Ord>(values: impl IntoIterator<Item = T>) -> Vec<T> {
    values
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn truncate_ms(t: OffsetDateTime) -> OffsetDateTime {
    let ns = t.unix_timestamp_nanos();
    OffsetDateTime::from_unix_timestamp_nanos(ns - ns.rem_euclid(1_000_000)).unwrap_or(t)
}

impl Ctx<'_> {
    fn issue(&mut self, field: &str, problem: String) {
        self.issues.push(FilterIssue::new(field, problem));
    }

    fn count(&mut self, field: &str, values: &[String]) -> bool {
        self.total += values.len();
        if values.len() > self.limits.max_values_per_field {
            self.issue(
                field,
                format!(
                    "at most {} values allowed",
                    self.limits.max_values_per_field
                ),
            );
            return false;
        }
        true
    }

    /// Parses every value with `parse`, recording an issue per invalid value.
    fn list<T: Ord>(
        &mut self,
        field: &str,
        values: &[String],
        mut parse: impl FnMut(&mut Self, &str) -> Result<T, String>,
    ) -> Vec<T> {
        if !self.count(field, values) {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(values.len());
        for v in values {
            match parse(self, v) {
                Ok(t) => out.push(t),
                Err(problem) => self.issue(field, problem),
            }
        }
        sorted(out)
    }

    fn lowercase(&mut self, field: &str, values: &[String]) -> Vec<String> {
        self.list(field, values, |_, v| {
            let v = v.trim().to_lowercase();
            if v.is_empty() || v.chars().count() > 200 {
                Err("values must be 1-200 characters".into())
            } else {
                Ok(v)
            }
        })
    }

    fn code<T: FromStr + Ord>(&mut self, field: &str, values: &[String]) -> Vec<T>
    where
        T::Err: std::fmt::Display,
    {
        self.list(field, values, |_, v| {
            v.parse::<T>().map_err(|e| e.to_string())
        })
    }

    fn category(&mut self, field: &str, values: &[String]) -> Vec<CategoryId> {
        self.list(field, values, |ctx, v| {
            ctx.taxonomy
                .category(v.trim().to_ascii_lowercase().as_str())
                .map(|c| c.id.clone())
                .ok_or_else(|| format!("unknown category `{v}` (see /v1/taxonomy/categories)"))
        })
    }

    fn country(&mut self, field: &str, values: &[String]) -> Vec<CountryCode> {
        self.list(field, values, |ctx, v| {
            let code = CountryCode::parse(v).map_err(|e| e.to_string())?;
            ctx.taxonomy
                .country(code.as_str())
                .map(|_| code)
                .ok_or_else(|| format!("unknown country `{v}`"))
        })
    }

    fn unit(&mut self, field: &str, value: Option<f32>, min: f32, max: f32) -> Option<f32> {
        let v = value?;
        if v.is_finite() && (min..=max).contains(&v) {
            Some(v)
        } else {
            self.issue(field, format!("must be within {min}..={max}"));
            None
        }
    }

    fn time(
        &mut self,
        field: &str,
        value: Option<&str>,
        now: OffsetDateTime,
    ) -> Option<OffsetDateTime> {
        let v = value?.trim();
        if let Ok(t) = OffsetDateTime::parse(v, &Rfc3339) {
            return Some(truncate_ms(t.to_offset(time::UtcOffset::UTC)));
        }
        if let Ok(d) = v.parse::<HumanDuration>() {
            let ago = time::Duration::try_from(d.get()).unwrap_or(time::Duration::ZERO);
            return Some(truncate_ms(now - ago));
        }
        self.issue(
            field,
            format!("`{v}` is neither an RFC 3339 timestamp nor a duration like 24h"),
        );
        None
    }
}

fn parse_scope(v: &str) -> Result<GeoScope, String> {
    serde_json::from_value(serde_json::Value::String(v.trim().to_ascii_lowercase()))
        .map_err(|_| format!("`{v}` is not local, national or international"))
}

fn parse_precision(v: &str) -> Result<GeoPrecision, String> {
    serde_json::from_value(serde_json::Value::String(v.trim().to_ascii_lowercase()))
        .map_err(|_| format!("`{v}` is not exact, city, state or country"))
}

/// The item filters of the configured map layers, by layer id (see `layer`).
#[derive(Debug, Clone, Default)]
pub struct LayerFilters(std::collections::BTreeMap<String, Filter>);

impl LayerFilters {
    /// Creates the set. Layer filters may not themselves use `layer`.
    pub fn new(layers: impl IntoIterator<Item = (String, Filter)>) -> Self {
        Self(layers.into_iter().collect())
    }

    /// A layer's filter.
    pub fn get(&self, id: &str) -> Option<&Filter> {
        self.0.get(id)
    }
}

impl Filter {
    /// Validates and normalizes against the taxonomy. `now` resolves relative times. The
    /// `layer` field is rejected (no layers known); see [`Filter::validate_with_layers`].
    pub fn validate(
        &self,
        taxonomy: &Taxonomy,
        limits: FilterLimits,
        now: OffsetDateTime,
    ) -> Result<ValidFilter, FilterError> {
        self.validate_with_layers(taxonomy, &LayerFilters::default(), limits, now)
    }

    /// Validates and normalizes against the taxonomy and the configured map layers.
    #[allow(clippy::too_many_lines)] // one block per field, in declaration order
    pub fn validate_with_layers(
        &self,
        taxonomy: &Taxonomy,
        layers: &LayerFilters,
        limits: FilterLimits,
        now: OffsetDateTime,
    ) -> Result<ValidFilter, FilterError> {
        let mut c = Ctx {
            taxonomy,
            issues: Vec::new(),
            total: 0,
            limits,
        };
        let mut v = ValidFilter {
            item_types: c.code("type", &self.item_type),
            categories: c.category("category", &self.category),
            subcategories: c.category("subcategory", &self.subcategory),
            tags_any: c.code("tags", &self.tags),
            tags_all: c.code("tags_all", &self.tags_all),
            ..ValidFilter::default()
        };

        v.continents = c.list("continent", &self.continent, |ctx, s| {
            let id = ContinentId::parse(s).map_err(|e| e.to_string())?;
            ctx.taxonomy
                .continent(id.as_str())
                .map(|_| id)
                .ok_or_else(|| format!("unknown continent `{s}`"))
        });
        let subregions: Vec<Vec<SubregionId>> = c.list("subregion", &self.subregion, |ctx, s| {
            let id = SubregionId::parse(s).map_err(|e| e.to_string())?;
            let all: Vec<SubregionId> = ctx
                .taxonomy
                .subregion_with_descendants(id.as_str())
                .into_iter()
                .map(|r| r.id.clone())
                .collect();
            if all.is_empty() {
                Err(format!("unknown subregion `{s}`"))
            } else {
                Ok(all)
            }
        });
        v.subregions = sorted(subregions.into_iter().flatten());
        v.countries = c.country("country", &self.country);
        if !self.bloc.is_empty() {
            let blocs: Vec<Vec<CountryCode>> = c.list("bloc", &self.bloc, |ctx, s| {
                ctx.taxonomy
                    .bloc(s.trim().to_ascii_uppercase().as_str())
                    .map(|b| b.members.clone())
                    .ok_or_else(|| format!("unknown bloc `{s}` (see /v1/taxonomy/blocs)"))
            });
            v.bloc_countries = Some(sorted(blocs.into_iter().flatten()));
        }
        v.states = c.code("state", &self.state);
        v.cities = c.lowercase("city", &self.city);
        v.scopes = c.list("scope", &self.scope, |_, s| parse_scope(s));
        v.languages = c.list("lang", &self.lang, |ctx, s| {
            let code = LanguageCode::parse(s).map_err(|e| e.to_string())?;
            ctx.taxonomy
                .language(code.as_str())
                .map(|_| code)
                .ok_or_else(|| format!("unknown language `{s}`"))
        });
        v.sources = c.code("source", &self.source);
        v.source_tier_max = match self.source_tier_max {
            Some(t) if (1..=5).contains(&t) => Some(t),
            Some(_) => {
                c.issue("source_tier_max", "must be within 1..=5".into());
                None
            }
            None => None,
        };
        v.entities = c.lowercase("entity", &self.entity);
        v.people = c.lowercase("person", &self.person);
        v.orgs = c.lowercase("org", &self.org);
        v.tickers = c.code("ticker", &self.ticker);
        v.exchanges = c.lowercase("exchange", &self.exchange);

        if let Some(q) = self.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            if q.chars().count() > limits.max_query_chars {
                c.issue(
                    "q",
                    format!("at most {} characters", limits.max_query_chars),
                );
            } else {
                v.q = Some(q.to_owned());
                v.q_terms = q.split_whitespace().map(str::to_lowercase).collect();
            }
        }
        v.sentiment_min = c.unit("sentiment_min", self.sentiment_min, -1.0, 1.0);
        v.sentiment_max = c.unit("sentiment_max", self.sentiment_max, -1.0, 1.0);
        v.importance_min = c.unit("importance_min", self.importance_min, 0.0, 1.0);
        v.severity_min = c.unit("severity_min", self.severity_min, 0.0, 1.0);
        if let (Some(lo), Some(hi)) = (v.sentiment_min, v.sentiment_max)
            && lo > hi
        {
            c.issue("sentiment_min", "must not exceed sentiment_max".into());
        }
        v.cluster_id = self.cluster_id.as_deref().and_then(|s| {
            let id = Ulid::from_string(s.trim()).ok();
            if id.is_none() {
                c.issue("cluster_id", format!("`{s}` is not a ULID"));
            }
            id
        });
        v.from = c.time("from", self.from.as_deref(), now);
        v.to = c.time("to", self.to.as_deref(), now);
        if let (Some(from), Some(to)) = (v.from, v.to)
            && from >= to
        {
            c.issue("from", "must be before `to`".into());
        }
        v.has_image = self.has_image;
        v.has_geo = self.has_geo;
        if let Some(b) = &self.bbox {
            match b.as_slice() {
                &[min_lon, min_lat, max_lon, max_lat]
                    if GeoPoint::new(min_lat, min_lon).is_ok()
                        && GeoPoint::new(max_lat, max_lon).is_ok()
                        && min_lon <= max_lon
                        && min_lat <= max_lat =>
                {
                    v.bbox = Some(BBox { min_lon, min_lat, max_lon, max_lat });
                }
                _ => c.issue(
                    "bbox",
                    "must be [min_lon, min_lat, max_lon, max_lat] within WGS84 ranges with min <= max".into(),
                ),
            }
        }
        if let Some(n) = self.near {
            match GeoPoint::new(n.lat, n.lon) {
                Ok(center)
                    if n.radius_km.is_finite() && n.radius_km > 0.0 && n.radius_km <= 20_000.0 =>
                {
                    v.near = Some(Near {
                        center,
                        radius_km: n.radius_km,
                    });
                }
                Ok(_) => c.issue("near", "radius_km must be within (0, 20000]".into()),
                Err(e) => c.issue("near", e.to_string()),
            }
        }
        v.geo_precisions = c.list("geo_precision", &self.geo_precision, |_, s| {
            parse_precision(s)
        });
        v.event_kinds = c.list("event_kind", &self.event_kind, |_, s| {
            EventKind::parse(s).map_err(|e| e.to_string())
        });
        v.layers = c.list("layer", &self.layer, |_, s| {
            let id = s.trim();
            match layers.get(id) {
                Some(f) if f.layer.is_empty() => Ok(id.to_owned()),
                Some(_) => Err(format!("layer `{id}` is misconfigured (nested layer)")),
                None => Err(format!("unknown layer `{id}` (see /v1/layers)")),
            }
        });
        for id in &v.layers {
            if let Some(filter) = layers.get(id) {
                match filter.validate(taxonomy, limits, now) {
                    Ok(valid) => v.layer_filters.push(valid),
                    Err(e) => c.issue("layer", format!("layer `{id}` is misconfigured: {e}")),
                }
            }
        }
        v.exclude_categories = c.category("exclude_category", &self.exclude_category);
        v.exclude_sources = c.code("exclude_source", &self.exclude_source);
        v.exclude_countries = c.country("exclude_country", &self.exclude_country);
        v.exclude_event_kinds = c.list("exclude_event_kind", &self.exclude_event_kind, |_, s| {
            EventKind::parse(s).map_err(|e| e.to_string())
        });

        if c.total > limits.max_total_values {
            let max = limits.max_total_values;
            c.issue(
                "filter",
                format!("at most {max} values allowed across all fields"),
            );
        }
        if c.issues.is_empty() {
            Ok(v)
        } else {
            Err(FilterError(c.issues))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    use std::path::Path;
    use std::sync::OnceLock;
    use wireroom_core::Taxonomy;

    /// The repository taxonomy, loaded once per test binary.
    pub(crate) fn taxonomy() -> &'static Taxonomy {
        static T: OnceLock<Taxonomy> = OnceLock::new();
        T.get_or_init(|| {
            wireroom_config::load_taxonomy(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy"),
            )
            .unwrap()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::taxonomy;
    use super::*;
    use crate::raw::NearSpec;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-12-13 12:00:00.123456 UTC);

    fn check(f: &Filter) -> Result<ValidFilter, FilterError> {
        f.validate(taxonomy(), FilterLimits::default(), NOW)
    }

    #[test]
    fn normalizes_codes_aliases_and_expansions() {
        let f = Filter {
            item_type: vec!["NEWS".into()],
            category: vec!["technology".into(), "politics".into()],
            country: vec!["gb".into(), "us".into(), "GB".into()],
            bloc: vec!["g7".into()],
            subregion: vec!["latin-america-and-the-caribbean".into()],
            lang: vec!["EN".into()],
            city: vec![" London ".into()],
            from: Some("24h".into()),
            to: Some("2026-12-13T11:00:00.999999Z".into()),
            ..Filter::default()
        };
        let v = check(&f).unwrap();
        assert_eq!(v.item_types, vec![ItemType::News]);
        assert_eq!(
            v.categories
                .iter()
                .map(CategoryId::as_str)
                .collect::<Vec<_>>(),
            vec!["politics", "science-technology"]
        );
        assert_eq!(
            v.countries
                .iter()
                .map(CountryCode::as_str)
                .collect::<Vec<_>>(),
            vec!["GB", "US"]
        );
        assert_eq!(v.bloc_countries.as_ref().unwrap().len(), 7);
        assert!(v.subregions.iter().any(|s| s.as_str() == "south-america"));
        assert_eq!(v.cities, vec!["london"]);
        assert_eq!(v.from, Some(datetime!(2026-12-12 12:00:00.123 UTC)));
        assert_eq!(v.to, Some(datetime!(2026-12-13 11:00:00.999 UTC)));
    }

    #[test]
    fn reports_every_problem() {
        let f = Filter {
            item_type: vec!["article".into()],
            category: vec!["astrology".into()],
            country: vec!["XY".into(), "USA".into()],
            bloc: vec!["WARSAW".into()],
            sentiment_min: Some(2.0),
            importance_min: Some(f32::NAN),
            from: Some("yesterday".into()),
            bbox: Some(vec![10.0, 0.0, -10.0, 5.0]),
            near: Some(NearSpec {
                lat: 0.0,
                lon: 0.0,
                radius_km: 0.0,
            }),
            cluster_id: Some("nope".into()),
            source_tier_max: Some(9),
            ..Filter::default()
        };
        let err = check(&f).unwrap_err();
        let fields: BTreeSet<&str> = err.0.iter().map(|i| i.field.as_str()).collect();
        for expected in [
            "type",
            "category",
            "country",
            "bloc",
            "sentiment_min",
            "importance_min",
            "from",
            "bbox",
            "near",
            "cluster_id",
            "source_tier_max",
        ] {
            assert!(fields.contains(expected), "missing {expected}: {err}");
        }
        assert_eq!(err.0.iter().filter(|i| i.field == "country").count(), 2);
    }

    #[test]
    fn enforces_limits() {
        let many: Vec<String> = (0..60).map(|i| format!("t{i}")).collect();
        let err = check(&Filter {
            tags: many,
            ..Filter::default()
        })
        .unwrap_err();
        assert!(err.to_string().contains("at most 50 values"));
        let err = check(&Filter {
            q: Some("x".repeat(300)),
            ..Filter::default()
        })
        .unwrap_err();
        assert_eq!(err.0[0].field, "q");
        let err = check(&Filter {
            from: Some("1h".into()),
            to: Some("2h".into()),
            ..Filter::default()
        })
        .unwrap_err();
        assert_eq!(err.0[0].field, "from");
    }
}
