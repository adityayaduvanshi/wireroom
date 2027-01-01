//! In-memory matcher: the reference semantics of the filter language. The SQL and Meilisearch
//! compilers must agree with it (property-tested in `wireroom-e2e`).

use time::OffsetDateTime;
use wireroom_core::{CategoryId, Item};

use crate::valid::ValidFilter;

fn any_in<T: PartialEq>(wanted: &[T], value: Option<&T>) -> bool {
    wanted.is_empty() || value.is_some_and(|v| wanted.contains(v))
}

/// Milliseconds since the epoch, rounded down (all time comparisons use millisecond precision).
pub(crate) fn floor_ms(t: OffsetDateTime) -> i64 {
    i64::try_from(t.unix_timestamp_nanos().div_euclid(1_000_000)).unwrap_or(i64::MAX)
}

/// A character that continues an ASCII word (in lowercased text).
fn is_word_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// Whether a `q` term is matched at word starts only. Terms in scripts written without spaces
/// (or starting with punctuation) match anywhere.
pub(crate) fn matches_at_word_start(term: &str) -> bool {
    term.starts_with(is_word_char)
}

/// Whether `text` contains `term` (both lowercase), at the start of a word when the term starts
/// with an ASCII letter or digit: `ai` finds "AI chips", not "said".
fn contains_term(text: &str, term: &str) -> bool {
    if !matches_at_word_start(term) {
        return text.contains(term);
    }
    let mut from = 0;
    while let Some(at) = text[from..].find(term).map(|i| from + i) {
        if !text[..at].ends_with(is_word_char) {
            return true;
        }
        from = at + 1; // the term starts with an ASCII character: still a char boundary
    }
    false
}

fn lower_contains(haystack: &[String], wanted: &[String]) -> bool {
    haystack.iter().any(|h| wanted.contains(&h.to_lowercase()))
}

impl ValidFilter {
    /// Whether `item` satisfies every constraint.
    #[allow(clippy::too_many_lines)] // one lazily evaluated check per filter field
    pub fn matches(&self, item: &Item) -> bool {
        let cat_or_sub = |set: &[CategoryId]| {
            item.category.as_ref().is_some_and(|c| set.contains(c))
                || item.subcategory.as_ref().is_some_and(|c| set.contains(c))
        };
        let r = &item.region;
        let e = &item.entities;
        let market = item.market.as_ref();
        // Evaluated lazily and in order: cheap, selective checks first; stops at the first miss.
        let checks: [&dyn Fn() -> bool; 39] = [
            &|| self.item_types.is_empty() || self.item_types.contains(&item.item_type),
            &|| self.categories.is_empty() || cat_or_sub(&self.categories),
            &|| any_in(&self.subcategories, item.subcategory.as_ref()),
            &|| self.tags_any.is_empty() || item.tags.iter().any(|t| self.tags_any.contains(t)),
            &|| self.tags_all.iter().all(|t| item.tags.contains(t)),
            &|| any_in(&self.continents, r.continent.as_ref()),
            &|| any_in(&self.subregions, r.subregion.as_ref()),
            &|| any_in(&self.countries, r.country.as_ref()),
            &|| {
                self.bloc_countries
                    .as_ref()
                    .is_none_or(|b| r.country.as_ref().is_some_and(|c| b.contains(c)))
            },
            &|| any_in(&self.states, r.state.as_ref()),
            &|| {
                self.cities.is_empty()
                    || r.city
                        .as_ref()
                        .is_some_and(|c| self.cities.contains(&c.to_lowercase()))
            },
            &|| any_in(&self.scopes, item.scope.as_ref()),
            &|| self.languages.is_empty() || self.languages.contains(&item.language),
            &|| self.sources.is_empty() || self.sources.contains(&item.source.id),
            &|| {
                self.source_tier_max
                    .is_none_or(|t| item.source.reliability_tier.get() <= t)
            },
            &|| {
                self.entities.is_empty()
                    || lower_contains(&e.people, &self.entities)
                    || lower_contains(&e.orgs, &self.entities)
                    || lower_contains(&e.places, &self.entities)
                    || e.tickers
                        .iter()
                        .any(|t| self.entities.contains(&t.as_str().to_lowercase()))
            },
            &|| self.people.is_empty() || lower_contains(&e.people, &self.people),
            &|| self.orgs.is_empty() || lower_contains(&e.orgs, &self.orgs),
            &|| {
                self.tickers.is_empty()
                    || e.tickers.iter().any(|t| self.tickers.contains(t))
                    || market.is_some_and(|m| self.tickers.contains(&m.symbol))
            },
            &|| {
                self.exchanges.is_empty()
                    || market
                        .and_then(|m| m.exchange.as_ref())
                        .is_some_and(|x| self.exchanges.contains(&x.to_lowercase()))
            },
            &|| {
                self.sentiment_min
                    .is_none_or(|m| item.sentiment.is_some_and(|s| f32::from(s) >= m))
            },
            &|| {
                self.sentiment_max
                    .is_none_or(|m| item.sentiment.is_some_and(|s| f32::from(s) <= m))
            },
            &|| {
                self.importance_min
                    .is_none_or(|m| f32::from(item.importance) >= m)
            },
            &|| self.cluster_id.is_none_or(|c| item.cluster_id == Some(c)),
            &|| {
                self.from
                    .is_none_or(|f| floor_ms(item.published_at) >= floor_ms(f))
            },
            &|| {
                self.to
                    .is_none_or(|t| floor_ms(item.published_at) < floor_ms(t))
            },
            &|| self.has_image.is_none_or(|h| item.image_url.is_some() == h),
            &|| self.has_geo.is_none_or(|h| item.geo.is_some() == h),
            &|| {
                self.bbox
                    .is_none_or(|b| item.geo.is_some_and(|g| b.contains(g)))
            },
            &|| {
                self.near.is_none_or(|n| {
                    item.geo
                        .is_some_and(|g| g.distance_km(n.center) <= n.radius_km)
                })
            },
            &|| any_in(&self.geo_precisions, item.geo_precision.as_ref()),
            &|| any_in(&self.event_kinds, item.event.as_ref().map(|ev| &ev.kind)),
            &|| {
                self.severity_min.is_none_or(|m| {
                    item.event
                        .as_ref()
                        .is_some_and(|ev| f32::from(ev.severity) >= m)
                })
            },
            &|| self.exclude_categories.is_empty() || !cat_or_sub(&self.exclude_categories),
            &|| !self.exclude_sources.contains(&item.source.id),
            &|| {
                r.country
                    .as_ref()
                    .is_none_or(|c| !self.exclude_countries.contains(c))
            },
            &|| {
                item.event
                    .as_ref()
                    .is_none_or(|e| !self.exclude_event_kinds.contains(&e.kind))
            },
            &|| {
                self.layer_filters.is_empty()
                    || self.layer_filters.iter().any(|layer| layer.matches(item))
            },
            // Last: the only check that builds a string per item.
            &|| {
                self.q_terms.is_empty() || {
                    let text = format!(
                        "{} {}",
                        item.title,
                        item.summary.as_deref().unwrap_or_default()
                    )
                    .to_lowercase();
                    self.q_terms.iter().all(|t| contains_term(&text, t))
                }
            },
        ];
        checks.iter().all(|check| check())
    }
}

/// Live quote matching. A subscription receives quote updates only if it asks for them, by
/// naming a market type (`quote`, `crypto`, `forex`, `index`, `commodity`) or a `ticker`, and
/// constrains nothing quotes do not have (place, category, language, ...). Time bounds are
/// ignored: updates are live.
#[derive(Debug, Clone, PartialEq)]
pub struct QuoteMatcher {
    types: Vec<wireroom_core::ItemType>,
    tickers: Vec<wireroom_core::Symbol>,
    exchanges: Vec<String>,
    sources: Vec<wireroom_core::SourceId>,
    exclude_sources: Vec<wireroom_core::SourceId>,
}

impl ValidFilter {
    /// The quote matcher of this filter, or `None` if it does not subscribe to quotes.
    pub fn quote_matcher(&self) -> Option<QuoteMatcher> {
        let wants = self.item_types.iter().any(|t| t.is_market()) || !self.tickers.is_empty();
        // Every constraint quotes cannot satisfy must be absent.
        let rest = Self {
            item_types: Vec::new(),
            tickers: Vec::new(),
            exchanges: Vec::new(),
            sources: Vec::new(),
            exclude_sources: Vec::new(),
            exclude_categories: Vec::new(),
            exclude_countries: Vec::new(),
            exclude_event_kinds: Vec::new(),
            from: None,
            to: None,
            ..self.clone()
        };
        (wants && rest == Self::default()).then(|| QuoteMatcher {
            types: self.item_types.clone(),
            tickers: self.tickers.clone(),
            exchanges: self.exchanges.clone(),
            sources: self.sources.clone(),
            exclude_sources: self.exclude_sources.clone(),
        })
    }
}

impl QuoteMatcher {
    /// Whether `quote` matches.
    pub fn matches(&self, quote: &wireroom_core::Quote) -> bool {
        (self.types.is_empty() || self.types.contains(&quote.kind))
            && (self.tickers.is_empty() || self.tickers.contains(&quote.market.symbol))
            && (self.exchanges.is_empty()
                || quote
                    .market
                    .exchange
                    .as_ref()
                    .is_some_and(|x| self.exchanges.contains(&x.to_lowercase())))
            && (self.sources.is_empty() || self.sources.contains(&quote.source))
            && !self.exclude_sources.contains(&quote.source)
    }
}

#[cfg(test)]
mod term_tests {
    use super::contains_term;

    #[test]
    fn terms_match_at_word_starts() {
        assert!(contains_term("fifa opens world cup sales", "fifa"));
        assert!(contains_term("a footballer's story", "football"));
        assert!(contains_term("the (fifa) ruling", "fifa"));
        assert!(!contains_term("officials said so", "ai"));
        assert!(contains_term("she said ai helps", "ai"));
        assert!(!contains_term("a new report", "port"));
        // A rejected match must not hide an overlapping one that starts a word.
        assert!(contains_term("ba-a-a", "a-a"));
    }

    #[test]
    fn terms_in_other_scripts_match_anywhere() {
        assert!(contains_term("中国足球协会", "足球"));
        assert!(contains_term("中国ai公司", "ai"));
        assert!(contains_term("чемпионат мира по футболу", "футбол"));
    }
}

#[cfg(test)]
mod quote_tests {
    use super::*;
    use crate::raw::Filter;

    fn quote(symbol: &str, kind: wireroom_core::ItemType) -> wireroom_core::Quote {
        serde_json::from_value(serde_json::json!({
            "kind": kind, "symbol": symbol, "price": 10.0, "exchange": "XNAS",
            "ts": "2026-12-15T15:00:00Z", "source": "finnhub-us"
        }))
        .unwrap()
    }

    fn matcher(f: &Filter) -> Option<QuoteMatcher> {
        f.validate(
            crate::valid::tests_support::taxonomy(),
            crate::FilterLimits::default(),
            time::OffsetDateTime::now_utc(),
        )
        .unwrap()
        .quote_matcher()
    }

    #[test]
    fn only_explicit_market_subscriptions_get_quotes() {
        use wireroom_core::ItemType::{Crypto, Quote};
        assert!(
            matcher(&Filter::default()).is_none(),
            "news feeds get no ticks"
        );
        let m = matcher(&Filter {
            item_type: vec!["quote".into(), "crypto".into()],
            ..Filter::default()
        })
        .unwrap();
        assert!(m.matches(&quote("AAPL", Quote)) && m.matches(&quote("BTCUSDT", Crypto)));
        let m = matcher(&Filter {
            ticker: vec!["AAPL".into()],
            exchange: vec!["xnas".into()],
            ..Filter::default()
        })
        .unwrap();
        assert!(m.matches(&quote("AAPL", Quote)));
        assert!(!m.matches(&quote("MSFT", Quote)));
        assert!(
            matcher(&Filter {
                item_type: vec!["quote".into()],
                country: vec!["US".into()],
                ..Filter::default()
            })
            .is_none(),
            "quotes have no country"
        );
    }
}
