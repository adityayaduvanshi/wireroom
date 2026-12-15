//! Subject naming.
//!
//! Items are published on `items.<type>.<continent>.<country>.<category>` so gateways can
//! subscribe to exactly the slices their clients need (e.g. `items.news.europe.>`). Missing
//! values become `_`.

use wireroom_core::{Item, Quote, SourceId};

/// Prefix of raw-item subjects.
pub const RAW_PREFIX: &str = "raw";
/// Prefix of enriched-item subjects.
pub const ITEMS_PREFIX: &str = "items";
/// Prefix of dead-letter subjects.
pub const DLQ_PREFIX: &str = "dlq";
/// Prefix of live quote updates (core NATS, not persisted: the latest value is in Postgres).
pub const QUOTES_PREFIX: &str = "quotes";

/// Makes a value safe as one subject token: lowercase, no `.`/whitespace/wildcards, `_` if empty.
pub fn token(value: Option<&str>) -> String {
    let cleaned: String = value
        .unwrap_or_default()
        .trim()
        .chars()
        .map(|c| match c {
            '.' | '*' | '>' | ' ' | '\t' | '\r' | '\n' => '-',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    if cleaned.is_empty() {
        "_".to_owned()
    } else {
        cleaned
    }
}

/// Subject for a raw item from `source`.
pub fn raw_subject(source: &SourceId) -> String {
    format!("{RAW_PREFIX}.{}", token(Some(source.as_str())))
}

/// Subject for a quote update: `quotes.<kind>.<symbol>`.
pub fn quote_subject(quote: &Quote) -> String {
    format!(
        "{QUOTES_PREFIX}.{}.{}",
        quote.kind,
        token(Some(quote.market.symbol.as_str()))
    )
}

/// Subject for an enriched item.
pub fn item_subject(item: &Item) -> String {
    format!(
        "{ITEMS_PREFIX}.{}.{}.{}.{}",
        item.item_type,
        token(item.region.continent.as_ref().map(AsRef::as_ref)),
        token(item.region.country.as_ref().map(AsRef::as_ref)),
        token(item.category.as_ref().map(AsRef::as_ref)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_safe() {
        assert_eq!(token(Some("GB")), "gb");
        assert_eq!(token(Some("gnews.in.tech")), "gnews-in-tech");
        assert_eq!(token(Some("a b*>")), "a-b--");
        assert_eq!(token(None), "_");
        assert_eq!(token(Some("  ")), "_");
    }

    #[test]
    fn raw_subject_has_one_token_per_source() {
        let id = SourceId::parse("gnews.in.tech").unwrap();
        assert_eq!(raw_subject(&id), "raw.gnews-in-tech");
    }
}
