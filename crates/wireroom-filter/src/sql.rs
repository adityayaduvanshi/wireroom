//! `ValidFilter` → SQL `WHERE` conditions over the `items` table (alias `i`).
//!
//! Every value is bound as a parameter (`QueryBuilder::push_bind`); nothing user-supplied is
//! concatenated into SQL text.

use sqlx::{Postgres, QueryBuilder};
use uuid_compat::to_uuid;

use crate::valid::ValidFilter;

mod uuid_compat {
    /// ULIDs are stored as UUIDs (same 128 bits).
    pub(super) fn to_uuid(id: ulid::Ulid) -> sqlx::types::Uuid {
        sqlx::types::Uuid::from_u128(id.0)
    }
}

fn strs<T: AsRef<str>>(values: &[T]) -> Vec<String> {
    values.iter().map(|v| v.as_ref().to_owned()).collect()
}

fn enum_strs<T: serde::Serialize>(values: &[T]) -> Vec<String> {
    values
        .iter()
        .filter_map(|v| serde_json::to_value(v).ok())
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// Appends ` AND <condition>` for one constraint.
struct Conditions<'b> {
    qb: &'b mut QueryBuilder<Postgres>,
}

impl Conditions<'_> {
    fn and(&mut self) -> &mut QueryBuilder<Postgres> {
        self.qb.push(" AND ");
        self.qb
    }

    fn text_any(&mut self, column: &str, values: Vec<String>) {
        if !values.is_empty() {
            self.and()
                .push(column)
                .push(" = ANY(")
                .push_bind(values)
                .push("::text[])");
        }
    }

    fn lower_jsonb_any(&mut self, path: &str, values: &[String]) {
        self.qb
            .push("EXISTS (SELECT 1 FROM jsonb_array_elements_text(COALESCE(")
            .push(path)
            .push(", '[]'::jsonb)) AS x(v) WHERE lower(x.v) = ANY(")
            .push_bind(values.to_vec())
            .push("::text[]))");
    }
}

impl ValidFilter {
    /// Appends the filter as ` AND ...` conditions. The query must already contain a `WHERE`
    /// clause (e.g. `WHERE TRUE`) and select from `items i`.
    #[allow(clippy::too_many_lines)] // one block per field, mirroring the matcher
    pub fn push_sql(&self, qb: &mut QueryBuilder<Postgres>) {
        let mut c = Conditions { qb };
        c.text_any("i.item_type", enum_strs(&self.item_types));
        if !self.categories.is_empty() {
            let v = strs(&self.categories);
            c.and()
                .push("(i.category = ANY(")
                .push_bind(v.clone())
                .push("::text[]) OR i.subcategory = ANY(")
                .push_bind(v)
                .push("::text[]))");
        }
        c.text_any("i.subcategory", strs(&self.subcategories));
        if !self.tags_any.is_empty() {
            c.and()
                .push("i.tags && ")
                .push_bind(strs(&self.tags_any))
                .push("::text[]");
        }
        if !self.tags_all.is_empty() {
            c.and()
                .push("i.tags @> ")
                .push_bind(strs(&self.tags_all))
                .push("::text[]");
        }
        c.text_any("i.continent", strs(&self.continents));
        c.text_any("i.subregion", strs(&self.subregions));
        c.text_any("i.country", strs(&self.countries));
        if let Some(bloc) = &self.bloc_countries {
            c.text_any("i.country", strs(bloc));
        }
        c.text_any("i.state", strs(&self.states));
        c.text_any("lower(i.city)", self.cities.clone());
        c.text_any("i.scope", enum_strs(&self.scopes));
        c.text_any("i.language", strs(&self.languages));
        c.text_any("i.source_id", strs(&self.sources));
        if let Some(t) = self.source_tier_max {
            c.and()
                .push("(i.doc->'source'->>'reliability_tier')::int <= ")
                .push_bind(i32::from(t));
        }
        if !self.entities.is_empty() {
            c.and().push("(");
            c.lower_jsonb_any("i.doc->'entities'->'people'", &self.entities);
            c.qb.push(" OR ");
            c.lower_jsonb_any("i.doc->'entities'->'orgs'", &self.entities);
            c.qb.push(" OR ");
            c.lower_jsonb_any("i.doc->'entities'->'places'", &self.entities);
            c.qb.push(" OR ");
            c.lower_jsonb_any("i.doc->'entities'->'tickers'", &self.entities);
            c.qb.push(")");
        }
        if !self.people.is_empty() {
            c.and();
            c.lower_jsonb_any("i.doc->'entities'->'people'", &self.people);
        }
        if !self.orgs.is_empty() {
            c.and();
            c.lower_jsonb_any("i.doc->'entities'->'orgs'", &self.orgs);
        }
        if !self.tickers.is_empty() {
            let v = strs(&self.tickers);
            c.and()
                .push("(COALESCE(i.doc->'entities'->'tickers', '[]'::jsonb) ?| ")
                .push_bind(v.clone())
                .push("::text[] OR i.doc->'market'->>'symbol' = ANY(")
                .push_bind(v)
                .push("::text[]))");
        }
        c.text_any(
            "lower(i.doc->'market'->>'exchange')",
            self.exchanges.clone(),
        );
        for term in &self.q_terms {
            // Same rule as the in-memory matcher: ASCII terms match at the start of a word.
            if crate::matcher::matches_at_word_start(term) {
                c.and()
                    .push("lower(i.title || ' ' || COALESCE(i.summary, '')) ~ ")
                    .push_bind(format!("(^|[^a-z0-9]){}", escape_regex(term)));
            } else {
                c.and()
                    .push("strpos(lower(i.title || ' ' || COALESCE(i.summary, '')), ")
                    .push_bind(term.clone())
                    .push(") > 0");
            }
        }
        if let Some(m) = self.sentiment_min {
            c.and().push("i.sentiment >= ").push_bind(m);
        }
        if let Some(m) = self.sentiment_max {
            c.and().push("i.sentiment <= ").push_bind(m);
        }
        if let Some(m) = self.importance_min {
            c.and().push("i.importance >= ").push_bind(m);
        }
        if let Some(id) = self.cluster_id {
            c.and().push("i.cluster_id = ").push_bind(to_uuid(id));
        }
        if let Some(f) = self.from {
            c.and().push("i.published_at >= ").push_bind(f);
        }
        if let Some(t) = self.to {
            c.and().push("i.published_at < ").push_bind(t);
        }
        if let Some(h) = self.has_image {
            c.and().push("(i.image_url IS NOT NULL) = ").push_bind(h);
        }
        if let Some(h) = self.has_geo {
            c.and().push("(i.geo IS NOT NULL) = ").push_bind(h);
        }
        if let Some(b) = self.bbox {
            c.and()
                .push("(i.geo IS NOT NULL AND ST_X(i.geo::geometry) BETWEEN ")
                .push_bind(b.min_lon)
                .push(" AND ")
                .push_bind(b.max_lon)
                .push(" AND ST_Y(i.geo::geometry) BETWEEN ")
                .push_bind(b.min_lat)
                .push(" AND ")
                .push_bind(b.max_lat)
                .push(")");
        }
        if let Some(n) = self.near {
            c.and()
                .push("ST_DWithin(i.geo, ST_SetSRID(ST_MakePoint(")
                .push_bind(n.center.lon())
                .push(", ")
                .push_bind(n.center.lat())
                .push("), 4326)::geography, ")
                .push_bind(n.radius_km * 1000.0)
                .push(", false)");
        }
        c.text_any("i.geo_precision", enum_strs(&self.geo_precisions));
        c.text_any(
            "i.event_kind",
            self.event_kinds
                .iter()
                .map(|k| k.as_str().to_owned())
                .collect(),
        );
        if let Some(m) = self.severity_min {
            c.and().push("i.severity >= ").push_bind(m);
        }
        if !self.exclude_categories.is_empty() {
            let v = strs(&self.exclude_categories);
            c.and()
                .push("(i.category IS NULL OR i.category <> ALL(")
                .push_bind(v.clone())
                .push("::text[])) AND (i.subcategory IS NULL OR i.subcategory <> ALL(")
                .push_bind(v)
                .push("::text[]))");
        }
        if !self.exclude_sources.is_empty() {
            c.and()
                .push("i.source_id <> ALL(")
                .push_bind(strs(&self.exclude_sources))
                .push("::text[])");
        }
        if !self.exclude_countries.is_empty() {
            c.and()
                .push("(i.country IS NULL OR i.country <> ALL(")
                .push_bind(strs(&self.exclude_countries))
                .push("::text[]))");
        }
        if !self.exclude_event_kinds.is_empty() {
            c.and()
                .push("(i.event_kind IS NULL OR i.event_kind <> ALL(")
                .push_bind(
                    self.exclude_event_kinds
                        .iter()
                        .map(|k| k.as_str().to_owned())
                        .collect::<Vec<_>>(),
                )
                .push("::text[]))");
        }
        if !self.layer_filters.is_empty() {
            let qb = c.and();
            qb.push("(");
            for (n, layer) in self.layer_filters.iter().enumerate() {
                if n > 0 {
                    qb.push(" OR ");
                }
                qb.push("(TRUE");
                layer.push_sql(qb);
                qb.push(")");
            }
            qb.push(")");
        }
    }
}

/// Escapes `term` for a Postgres regular expression: a backslash before an ASCII punctuation
/// character always means that character.
fn escape_regex(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    for c in term.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn regex_metacharacters_are_literal() {
        assert_eq!(super::escape_regex("c++.(x)_a"), r"c\+\+\.\(x\)\_a");
    }

    use super::*;
    use crate::raw::Filter;
    use wireroom_core::Taxonomy;

    fn sql_for(f: &Filter, tax: &Taxonomy) -> String {
        let v = f
            .validate(
                tax,
                crate::FilterLimits::default(),
                time::OffsetDateTime::now_utc(),
            )
            .unwrap();
        let mut qb = QueryBuilder::<Postgres>::new("SELECT i.id FROM items i WHERE TRUE");
        v.push_sql(&mut qb);
        qb.sql().as_str().to_owned()
    }

    #[test]
    fn layers_expand_to_alternatives() {
        let tax = crate::valid::tests_support::taxonomy();
        let layers = crate::LayerFilters::new([
            (
                "quakes".to_owned(),
                Filter {
                    event_kind: vec!["earthquake".into()],
                    ..Filter::default()
                },
            ),
            (
                "gb".to_owned(),
                Filter {
                    country: vec!["GB".into()],
                    ..Filter::default()
                },
            ),
        ]);
        let now = time::OffsetDateTime::now_utc();
        let f = Filter {
            layer: vec!["quakes".into(), "gb".into()],
            ..Filter::default()
        };
        let v = f
            .validate_with_layers(tax, &layers, crate::FilterLimits::default(), now)
            .unwrap();
        assert_eq!(v.layers, vec!["gb".to_owned(), "quakes".to_owned()]);
        let mut qb = QueryBuilder::<Postgres>::new("SELECT i.id FROM items i WHERE TRUE");
        v.push_sql(&mut qb);
        let sql = qb.sql().as_str().to_owned();
        assert!(sql.contains(")) OR (TRUE AND i.event_kind"), "{sql}");
        let meili = v.to_meili().unwrap();
        assert!(meili.contains(" OR "), "{meili}");

        let unknown = Filter {
            layer: vec!["nope".into()],
            ..Filter::default()
        };
        let err = unknown
            .validate_with_layers(tax, &layers, crate::FilterLimits::default(), now)
            .unwrap_err();
        assert!(err.to_string().contains("unknown layer `nope`"), "{err}");
        assert!(
            unknown
                .validate(tax, crate::FilterLimits::default(), now)
                .is_err()
        );
    }

    #[test]
    fn values_are_always_bound() {
        let tax = crate::valid::tests_support::taxonomy();
        let f = Filter {
            country: vec!["GB".into()],
            q: Some("'; DROP TABLE items; --".into()),
            category: vec!["politics".into()],
            ..Filter::default()
        };
        let sql = sql_for(&f, tax);
        assert!(!sql.contains("DROP"), "{sql}");
        assert!(!sql.contains("politics") && !sql.contains("GB"), "{sql}");
        assert!(sql.contains("$1") && sql.contains("$4"), "{sql}");
    }

    #[test]
    fn empty_filter_adds_nothing() {
        let tax = crate::valid::tests_support::taxonomy();
        assert_eq!(
            sql_for(&Filter::default(), tax),
            "SELECT i.id FROM items i WHERE TRUE"
        );
    }
}
