//! Market data adapters (M5, ADR-0016). Each produces raw items carrying a [`Quote`]; the
//! enricher sends them down the quote fast path instead of the item pipeline.
//!
//! * [`quotes::QuotesSource`] (`quotes`): polled stock / ETF quotes through a chain of
//!   [`providers::QuoteProvider`]s (Finnhub, then Alpha Vantage), with free keys the operator sets.
//! * [`binance::BinanceSource`] (`binance_ws`), [`coinbase::CoinbaseSource`] (`coinbase_ws`): public
//!   crypto WebSocket tickers, reconnecting with backoff.
//! * [`ecb::EcbSource`] (`forex_ecb`): ECB euro reference rates (daily), crossed into any pair.
//!
//! Yahoo Finance and Stooq are not used: their robots.txt disallows automated access.

pub mod binance;
pub mod coinbase;
pub mod ecb;
pub mod providers;
pub mod quotes;
pub(crate) mod ws;

use serde::Deserialize;
use time::OffsetDateTime;
use wireroom_core::{
    CurrencyCode, ItemType, MarketCalendar, MarketData, MarketState, Quote, RawItem,
    SourceSnapshot, Symbol,
};

/// A symbol as configured in a market source.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SymbolSpec {
    /// Symbol as the provider knows it (e.g. `AAPL`, `BTCUSDT`, `BTC-USD`, `EURUSD`).
    pub symbol: Symbol,
    /// Display name.
    #[serde(default)]
    pub name: Option<String>,
    /// Market calendar id of its exchange (`XNAS`, `CRYPTO`, `FX`).
    #[serde(default)]
    pub exchange: Option<String>,
    /// `quote`, `crypto`, `forex`, `index` or `commodity`.
    #[serde(default = "default_kind")]
    pub kind: ItemType,
    /// Quote currency.
    #[serde(default)]
    pub currency: Option<CurrencyCode>,
}

fn default_kind() -> ItemType {
    ItemType::Quote
}

/// A provider's observation of one symbol.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Observation {
    /// Last price.
    pub price: f64,
    /// Change vs. previous close / open of the window.
    pub change: Option<f64>,
    /// Percentage change.
    pub change_pct: Option<f64>,
    /// Volume as reported.
    pub volume: Option<f64>,
    /// Observation time.
    pub ts: OffsetDateTime,
}

/// Builds the quote of `spec` from an observation; the session state comes from the calendar.
pub(crate) fn make_quote(
    spec: &SymbolSpec,
    obs: Observation,
    snapshot: &SourceSnapshot,
    provider: &str,
    calendar: &MarketCalendar,
) -> Quote {
    let market_state = spec
        .exchange
        .as_deref()
        .and_then(|x| calendar.state(x, obs.ts))
        .or(match spec.kind {
            ItemType::Crypto => Some(MarketState::Continuous),
            _ => None,
        });
    Quote {
        kind: spec.kind,
        market: MarketData {
            symbol: spec.symbol.clone(),
            exchange: spec.exchange.clone(),
            price: obs.price,
            change: obs.change.filter(|v| v.is_finite()),
            change_pct: obs.change_pct.filter(|v| v.is_finite()),
            volume: obs.volume.filter(|v| v.is_finite()),
            currency: spec.currency.clone(),
            market_state,
        },
        name: spec.name.clone(),
        ts: obs.ts,
        source: snapshot.reference.id.clone(),
        provider: Some(provider.to_owned()),
    }
}

/// Wraps a quote in a raw item (title = name or symbol).
pub(crate) fn quote_raw(
    quote: Quote,
    snapshot: &SourceSnapshot,
    fetched_at: OffsetDateTime,
) -> RawItem {
    RawItem {
        source: snapshot.clone(),
        guid: None,
        url: None,
        title: quote
            .name
            .clone()
            .unwrap_or_else(|| quote.market.symbol.to_string()),
        summary: None,
        image_url: None,
        published_at: Some(quote.ts),
        updated_at: None,
        fetched_at,
        language: None,
        authors: Vec::new(),
        categories: Vec::new(),
        extra: serde_json::Value::Null,
        location: None,
        event: None,
        quote: Some(quote),
    }
}

/// Parses a decimal string as sent by exchange APIs.
pub(crate) fn num(value: Option<&serde_json::Value>) -> Option<f64> {
    match value? {
        serde_json::Value::String(s) => s.trim().trim_end_matches('%').parse().ok(),
        serde_json::Value::Number(n) => n.as_f64(),
        _ => None,
    }
    .filter(|v: &f64| v.is_finite())
}

/// `(change, change_pct)` from a price and a reference price.
pub(crate) fn change_from(price: f64, reference: Option<f64>) -> (Option<f64>, Option<f64>) {
    match reference {
        Some(r) if r > 0.0 => (Some(price - r), Some((price - r) / r * 100.0)),
        _ => (None, None),
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use wireroom_core::{ItemType, ReliabilityTier, SourceDefaults, SourceId, SourceRef};

    use super::*;

    pub(crate) fn snapshot() -> SourceSnapshot {
        SourceSnapshot {
            reference: SourceRef {
                id: SourceId::parse("test-markets").unwrap(),
                name: "Test markets".into(),
                domain: None,
                country: None,
                reliability_tier: ReliabilityTier::default(),
            },
            defaults: SourceDefaults {
                item_type: ItemType::Quote,
                ..SourceDefaults::default()
            },
        }
    }

    pub(crate) fn definition(
        kind: &str,
        url: Option<&str>,
        options: serde_json::Value,
    ) -> crate::definition::SourceDefinition {
        let mut def = crate::events::test_support::definition(kind, url, options);
        def.defaults.item_type = ItemType::Quote;
        def
    }
}
