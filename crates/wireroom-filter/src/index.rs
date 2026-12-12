//! Inverted index of subscriptions, for real-time fan-out.
//!
//! Each subscription is indexed under its most selective necessary condition (countries, then
//! categories, then tickers, then item types; otherwise it is a wildcard). For an item, only the
//! subscriptions under the item's own country / category / subcategory / tickers / type plus the
//! wildcards are candidates; each candidate is then checked with the full matcher. Because every
//! index key is implied by the filter, no matching subscription is ever missed.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::Arc;

use wireroom_core::{CategoryId, CountryCode, Item, ItemType, Symbol};

use crate::valid::ValidFilter;

/// Where a subscription is indexed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Slot {
    Countries(Vec<CountryCode>),
    Categories(Vec<CategoryId>),
    Tickers(Vec<Symbol>),
    Types(Vec<ItemType>),
    Wildcard,
}

fn slot(filter: &ValidFilter) -> Slot {
    // Countries the item must be in (country list ∩ bloc members). If the intersection is empty
    // the filter can never match; indexing it under its country list is still correct.
    let countries: Vec<CountryCode> = match &filter.bloc_countries {
        Some(bloc) if filter.countries.is_empty() => bloc.clone(),
        Some(bloc) => {
            let both: Vec<CountryCode> = filter
                .countries
                .iter()
                .filter(|c| bloc.contains(c))
                .cloned()
                .collect();
            if both.is_empty() {
                filter.countries.clone()
            } else {
                both
            }
        }
        None => filter.countries.clone(),
    };
    if !countries.is_empty() {
        Slot::Countries(countries)
    } else if !filter.categories.is_empty() {
        Slot::Categories(filter.categories.clone())
    } else if !filter.subcategories.is_empty() {
        Slot::Categories(filter.subcategories.clone())
    } else if !filter.tickers.is_empty() {
        Slot::Tickers(filter.tickers.clone())
    } else if !filter.item_types.is_empty() {
        Slot::Types(filter.item_types.clone())
    } else {
        Slot::Wildcard
    }
}

/// Subscriptions in one index bucket, with their filters stored inline.
type Bucket<K> = HashMap<K, Arc<ValidFilter>>;

/// Subscriptions keyed by `K`.
#[derive(Debug)]
pub struct SubscriptionIndex<K: Clone + Eq + Hash> {
    subs: HashMap<K, (Arc<ValidFilter>, Slot)>,
    by_country: HashMap<CountryCode, Bucket<K>>,
    by_category: HashMap<CategoryId, Bucket<K>>,
    by_ticker: HashMap<Symbol, Bucket<K>>,
    by_type: HashMap<ItemType, Bucket<K>>,
    wildcard: Bucket<K>,
}

impl<K: Clone + Eq + Hash> Default for SubscriptionIndex<K> {
    fn default() -> Self {
        Self {
            subs: HashMap::new(),
            by_country: HashMap::new(),
            by_category: HashMap::new(),
            by_ticker: HashMap::new(),
            by_type: HashMap::new(),
            wildcard: HashMap::new(),
        }
    }
}

fn add<V: Eq + Hash, K: Eq + Hash + Clone>(
    map: &mut HashMap<V, Bucket<K>>,
    values: impl IntoIterator<Item = V>,
    key: &K,
    filter: &Arc<ValidFilter>,
) {
    for v in values {
        map.entry(v)
            .or_default()
            .insert(key.clone(), Arc::clone(filter));
    }
}

fn remove<V: Eq + Hash + Clone, K: Eq + Hash>(
    map: &mut HashMap<V, Bucket<K>>,
    values: &[V],
    key: &K,
) {
    for v in values {
        if let Some(bucket) = map.get_mut(v) {
            bucket.remove(key);
            if bucket.is_empty() {
                map.remove(v);
            }
        }
    }
}

impl<K: Clone + Eq + Hash> SubscriptionIndex<K> {
    /// Creates an empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of subscriptions.
    pub fn len(&self) -> usize {
        self.subs.len()
    }

    /// Whether empty.
    pub fn is_empty(&self) -> bool {
        self.subs.is_empty()
    }

    /// Adds or replaces a subscription.
    pub fn insert(&mut self, key: K, filter: ValidFilter) {
        self.remove(&key);
        let filter = Arc::new(filter);
        let slot = slot(&filter);
        match &slot {
            Slot::Countries(v) => add(&mut self.by_country, v.iter().cloned(), &key, &filter),
            Slot::Categories(v) => add(&mut self.by_category, v.iter().cloned(), &key, &filter),
            Slot::Tickers(v) => add(&mut self.by_ticker, v.iter().cloned(), &key, &filter),
            Slot::Types(v) => add(&mut self.by_type, v.iter().copied(), &key, &filter),
            Slot::Wildcard => {
                self.wildcard.insert(key.clone(), Arc::clone(&filter));
            }
        }
        self.subs.insert(key, (filter, slot));
    }

    /// Removes a subscription; returns its filter.
    pub fn remove(&mut self, key: &K) -> Option<Arc<ValidFilter>> {
        let (filter, slot) = self.subs.remove(key)?;
        match &slot {
            Slot::Countries(v) => remove(&mut self.by_country, v, key),
            Slot::Categories(v) => remove(&mut self.by_category, v, key),
            Slot::Tickers(v) => remove(&mut self.by_ticker, v, key),
            Slot::Types(v) => remove(&mut self.by_type, v, key),
            Slot::Wildcard => {
                self.wildcard.remove(key);
            }
        }
        Some(filter)
    }

    /// The filter of a subscription.
    pub fn get(&self, key: &K) -> Option<&ValidFilter> {
        self.subs.get(key).map(|(f, _)| f.as_ref())
    }

    /// All filters (for subject planning).
    pub fn filters(&self) -> impl Iterator<Item = &ValidFilter> {
        self.subs.values().map(|(f, _)| f.as_ref())
    }

    /// Keys of every subscription matching `item`.
    pub fn matching(&self, item: &Item) -> Vec<K> {
        let mut out = Vec::new();
        let mut check = |bucket: &Bucket<K>| {
            out.extend(
                bucket
                    .iter()
                    .filter(|(_, f)| f.matches(item))
                    .map(|(k, _)| k.clone()),
            );
        };
        check(&self.wildcard);
        if let Some(b) = item
            .region
            .country
            .as_ref()
            .and_then(|c| self.by_country.get(c))
        {
            check(b);
        }
        if let Some(b) = self.by_type.get(&item.item_type) {
            check(b);
        }
        // A subscription may be indexed under several categories or tickers that the same item
        // carries; those lookups can yield duplicates, removed below.
        let mut multi = 0;
        for cat in [&item.category, &item.subcategory].into_iter().flatten() {
            if let Some(b) = self.by_category.get(cat) {
                check(b);
                multi += 1;
            }
        }
        for t in item
            .entities
            .tickers
            .iter()
            .chain(item.market.as_ref().map(|m| &m.symbol))
        {
            if let Some(b) = self.by_ticker.get(t) {
                check(b);
                multi += 1;
            }
        }
        if multi > 1 {
            let mut seen = HashSet::with_capacity(out.len());
            out.retain(|k| seen.insert(k.clone()));
        }
        out
    }

    /// Reference implementation: checks every subscription (tests and benchmarks).
    pub fn matching_scan(&self, item: &Item) -> Vec<K> {
        self.subs
            .iter()
            .filter(|(_, (f, _))| f.matches(item))
            .map(|(k, _)| k.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FilterLimits;
    use crate::raw::Filter;
    use crate::valid::tests_support::taxonomy;
    use proptest::prelude::*;
    use time::macros::datetime;
    use wireroom_core::{
        ClassificationMeta, Entities, Importance, LanguageCode, ReliabilityTier, SourceId,
        SourceRef,
    };

    fn item(
        country: Option<&str>,
        category: Option<&str>,
        sub: Option<&str>,
        kind: ItemType,
        tickers: &[&str],
    ) -> Item {
        let tax = taxonomy();
        Item {
            id: ulid::Ulid::generate(),
            item_type: kind,
            title: "t".into(),
            summary: None,
            url: None,
            image_url: None,
            source: SourceRef {
                id: SourceId::parse("s").unwrap(),
                name: "s".into(),
                domain: None,
                country: None,
                reliability_tier: ReliabilityTier::default(),
            },
            published_at: datetime!(2026-12-10 00:00 UTC),
            ingested_at: datetime!(2026-12-10 00:00 UTC),
            updated_at: datetime!(2026-12-10 00:00 UTC),
            language: LanguageCode::parse("en").unwrap(),
            translations: vec![],
            category: category.map(|c| CategoryId::parse(c).unwrap()),
            subcategory: sub.map(|c| CategoryId::parse(c).unwrap()),
            tags: vec![],
            region: country
                .and_then(|c| tax.region_for_country(c))
                .unwrap_or_default(),
            scope: None,
            geo: None,
            geo_precision: None,
            event: None,
            entities: Entities {
                tickers: tickers.iter().map(|t| Symbol::parse(t).unwrap()).collect(),
                ..Entities::default()
            },
            sentiment: None,
            importance: Importance::new(0.5).unwrap(),
            cluster_id: None,
            market: None,
            classification: ClassificationMeta::default(),
            extra: serde_json::Value::Null,
        }
    }

    fn pick(values: &'static [&'static str]) -> impl Strategy<Value = Vec<String>> {
        prop_oneof![
            2 => Just(Vec::new()),
            1 => proptest::sample::subsequence(values, 1..=values.len().min(2)).prop_map(|v| v.into_iter().map(str::to_owned).collect()),
        ]
    }

    fn filter() -> impl Strategy<Value = Filter> {
        (
            pick(&["GB", "FR", "IN"]),
            pick(&["EU", "G7"]),
            pick(&["politics", "election", "sport"]),
            pick(&["election"]),
            pick(&["AAPL"]),
            pick(&["news", "event"]),
        )
            .prop_map(
                |(country, bloc, category, subcategory, ticker, kind)| Filter {
                    country,
                    bloc,
                    category,
                    subcategory,
                    ticker,
                    item_type: kind,
                    ..Filter::default()
                },
            )
    }

    proptest! {
        #[test]
        fn index_lookup_equals_full_scan(filters in proptest::collection::vec(filter(), 1..40)) {
            let mut index = SubscriptionIndex::new();
            for (i, f) in filters.iter().enumerate() {
                let v = f.validate(taxonomy(), FilterLimits::default(), time::OffsetDateTime::now_utc()).unwrap();
                index.insert(i, v);
            }
            let items = [
                item(Some("GB"), Some("politics"), Some("election"), ItemType::News, &[]),
                item(Some("FR"), Some("sport"), None, ItemType::News, &["AAPL"]),
                item(Some("IN"), None, None, ItemType::Event, &[]),
                item(None, Some("politics"), None, ItemType::News, &["AAPL"]),
                item(Some("JP"), None, None, ItemType::News, &[]),
            ];
            for it in &items {
                let mut fast = index.matching(it);
                let mut slow = index.matching_scan(it);
                fast.sort_unstable();
                slow.sort_unstable();
                prop_assert_eq!(fast, slow);
            }
        }
    }

    #[test]
    fn insert_replace_remove() {
        let mut index = SubscriptionIndex::new();
        let v = |f: Filter| {
            f.validate(
                taxonomy(),
                FilterLimits::default(),
                time::OffsetDateTime::now_utc(),
            )
            .unwrap()
        };
        index.insert(
            "a",
            v(Filter {
                country: vec!["GB".into()],
                ..Filter::default()
            }),
        );
        index.insert("b", v(Filter::default()));
        let gb = item(Some("GB"), None, None, ItemType::News, &[]);
        let mut hits = index.matching(&gb);
        hits.sort_unstable();
        assert_eq!(hits, vec!["a", "b"]);
        index.insert(
            "a",
            v(Filter {
                country: vec!["FR".into()],
                ..Filter::default()
            }),
        );
        assert_eq!(index.matching(&gb), vec!["b"]);
        assert!(index.remove(&"b").is_some());
        assert_eq!(index.matching(&gb), Vec::<&str>::new());
        assert_eq!(index.len(), 1);
    }
}
