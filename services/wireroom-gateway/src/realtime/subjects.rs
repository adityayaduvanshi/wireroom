//! Which NATS `items.*` subjects this replica needs, derived from its local subscriptions.
//!
//! Items are published on `items.<type>.<continent>.<country>.<category>`. A subscription that
//! constrains some of those fields only needs the matching subjects; a replica subscribes to the
//! union. Large or unconstrained unions collapse to `items.>`.

use std::collections::BTreeSet;

use wireroom_bus::subjects::{ITEMS_PREFIX, token};
use wireroom_core::Taxonomy;
use wireroom_filter::ValidFilter;

/// Patterns per subscription before a dimension is widened to `*`.
const MAX_PER_SUBSCRIPTION: usize = 64;
/// Patterns per replica before everything collapses to `items.>`.
const MAX_TOTAL: usize = 256;

/// The "everything" subject.
pub(crate) fn all() -> String {
    format!("{ITEMS_PREFIX}.>")
}

fn dims(filter: &ValidFilter, taxonomy: &Taxonomy) -> [Vec<String>; 4] {
    let types: Vec<String> = filter
        .item_types
        .iter()
        .map(|t| t.as_str().to_owned())
        .collect();
    let continents: Vec<String> = filter
        .continents
        .iter()
        .map(|c| token(Some(c.as_str())))
        .collect();
    let countries: Vec<String> = match &filter.bloc_countries {
        Some(bloc) if filter.countries.is_empty() => {
            bloc.iter().map(|c| token(Some(c.as_str()))).collect()
        }
        Some(bloc) => filter
            .countries
            .iter()
            .filter(|c| bloc.contains(c))
            .map(|c| token(Some(c.as_str())))
            .collect(),
        None => filter
            .countries
            .iter()
            .map(|c| token(Some(c.as_str())))
            .collect(),
    };
    // Items carry their top-level category in the subject. `category=X` also matches items whose
    // subcategory is X, so only filters naming top-level categories can narrow this token.
    let all_top_level = filter.categories.iter().all(|c| {
        taxonomy
            .category(c.as_str())
            .is_some_and(|cat| cat.parent.is_none())
    });
    let categories: Vec<String> = if all_top_level {
        filter
            .categories
            .iter()
            .map(|c| token(Some(c.as_str())))
            .collect()
    } else {
        Vec::new()
    };
    [types, continents, countries, categories]
}

fn product(dims: &[Vec<String>; 4]) -> Vec<String> {
    let star = vec!["*".to_owned()];
    let pick = |d: &Vec<String>| {
        if d.is_empty() {
            star.clone()
        } else {
            d.clone()
        }
    };
    let [a, b, c, d] = [
        pick(&dims[0]),
        pick(&dims[1]),
        pick(&dims[2]),
        pick(&dims[3]),
    ];
    let mut out = Vec::with_capacity(a.len() * b.len() * c.len() * d.len());
    for x in &a {
        for y in &b {
            for z in &c {
                for w in &d {
                    out.push(format!("{ITEMS_PREFIX}.{x}.{y}.{z}.{w}"));
                }
            }
        }
    }
    out
}

/// Subject patterns for one subscription.
pub(crate) fn for_filter(filter: &ValidFilter, taxonomy: &Taxonomy) -> Vec<String> {
    let mut d = dims(filter, taxonomy);
    // Widen the largest dimension until the product is small enough.
    while d.iter().map(|v| v.len().max(1)).product::<usize>() > MAX_PER_SUBSCRIPTION {
        if let Some(widest) = d.iter_mut().max_by_key(|v| v.len()) {
            widest.clear();
        }
    }
    if d.iter().all(Vec::is_empty) {
        return vec![all()];
    }
    product(&d)
}

/// The replica-wide set of subjects for all local subscriptions.
pub(crate) fn plan<'a>(
    filters: impl Iterator<Item = &'a ValidFilter>,
    taxonomy: &Taxonomy,
) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for f in filters {
        for s in for_filter(f, taxonomy) {
            if s == all() {
                return BTreeSet::from([all()]);
            }
            set.insert(s);
            if set.len() > MAX_TOTAL {
                return BTreeSet::from([all()]);
            }
        }
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use wireroom_filter::{Filter, FilterLimits};

    fn tax() -> Taxonomy {
        wireroom_config::load_taxonomy(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy"),
        )
        .unwrap()
    }

    #[allow(clippy::needless_pass_by_value)] // terse test helper
    fn v(t: &Taxonomy, f: Filter) -> ValidFilter {
        f.validate(t, FilterLimits::default(), time::OffsetDateTime::now_utc())
            .unwrap()
    }

    #[test]
    fn narrows_by_type_country_category() {
        let t = tax();
        let f = v(
            &t,
            Filter {
                item_type: vec!["news".into()],
                country: vec!["IN".into(), "GB".into()],
                category: vec!["politics".into()],
                ..Filter::default()
            },
        );
        assert_eq!(
            for_filter(&f, &t),
            vec!["items.news.*.gb.politics", "items.news.*.in.politics"]
        );
    }

    #[test]
    fn subcategories_and_unconstrained_filters_widen() {
        let t = tax();
        let f = v(
            &t,
            Filter {
                category: vec!["election".into()],
                ..Filter::default()
            },
        );
        assert_eq!(for_filter(&f, &t), vec![all()]);
        let f = v(
            &t,
            Filter {
                lang: vec!["en".into()],
                ..Filter::default()
            },
        );
        assert_eq!(for_filter(&f, &t), vec![all()]);
    }

    #[test]
    fn large_products_collapse() {
        let t = tax();
        let f = v(
            &t,
            Filter {
                bloc: vec!["AU".into()],
                category: vec!["politics".into(), "sport".into()],
                ..Filter::default()
            },
        );
        let subjects = for_filter(&f, &t);
        assert!(subjects.len() <= MAX_PER_SUBSCRIPTION, "{}", subjects.len());
        let plan = plan([&f, &v(&t, Filter::default())].into_iter(), &t);
        assert_eq!(plan, BTreeSet::from([all()]));
    }
}
