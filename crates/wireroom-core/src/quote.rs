//! [`Quote`]: one price observation of a market symbol (stock, ETF, index proxy, crypto pair,
//! currency pair, commodity proxy).
//!
//! Quotes are not stored as items: they flow through the fast path (`quotes` time series, latest
//! value per symbol, coalesced live updates) described in ADR-0016.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::codes::SourceId;
use crate::item::{ItemError, ItemType, MarketData};

/// A price observation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Quote {
    /// What is quoted: `quote` (stock/ETF), `crypto`, `forex`, `index`, `commodity`.
    pub kind: ItemType,
    /// Symbol, price, change, volume, currency, exchange and session state.
    #[serde(flatten)]
    pub market: MarketData,
    /// Display name (e.g. `Apple Inc.`, `S&P 500 (SPY ETF)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// When the price was observed (exchange time, UTC).
    #[serde(with = "time::serde::rfc3339")]
    pub ts: OffsetDateTime,
    /// Configured source that produced it.
    pub source: SourceId,
    /// Upstream provider (e.g. `finnhub`, `binance`), when a source can use several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

fn finite(field: &'static str, value: Option<f64>) -> Result<(), ItemError> {
    match value {
        Some(v) if !v.is_finite() => Err(ItemError {
            field,
            reason: "must be a finite number".into(),
        }),
        _ => Ok(()),
    }
}

impl Quote {
    /// Checks the kind and numeric fields.
    pub fn validate(&self) -> Result<(), ItemError> {
        if !self.kind.is_market() {
            return Err(ItemError {
                field: "kind",
                reason: format!("`{}` is not a market type", self.kind.as_str()),
            });
        }
        if !(self.market.price.is_finite() && self.market.price > 0.0) {
            return Err(ItemError {
                field: "price",
                reason: "must be a positive finite number".into(),
            });
        }
        finite("change", self.market.change)?;
        finite("change_pct", self.market.change_pct)?;
        finite("volume", self.market.volume)?;
        if self.name.as_ref().is_some_and(|n| n.chars().count() > 200) {
            return Err(ItemError {
                field: "name",
                reason: "at most 200 characters".into(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::Symbol;

    pub(crate) fn quote(kind: ItemType, price: f64) -> Quote {
        Quote {
            kind,
            market: MarketData {
                symbol: Symbol::parse("BTCUSDT").unwrap(),
                exchange: Some("binance".into()),
                price,
                change: Some(-120.5),
                change_pct: Some(-0.26),
                volume: Some(1234.5),
                currency: None,
                market_state: None,
            },
            name: Some("Bitcoin / Tether".into()),
            ts: OffsetDateTime::from_unix_timestamp(1_797_000_000).unwrap(),
            source: SourceId::parse("binance-spot").unwrap(),
            provider: Some("binance".into()),
        }
    }

    #[test]
    fn validates_and_round_trips() {
        let q = quote(ItemType::Crypto, 45_632.05);
        q.validate().unwrap();
        let json = serde_json::to_value(&q).unwrap();
        assert_eq!(json["symbol"], "BTCUSDT", "market data is flattened");
        assert_eq!(json["kind"], "crypto");
        assert_eq!(serde_json::from_value::<Quote>(json).unwrap(), q);
        assert!(quote(ItemType::News, 1.0).validate().is_err());
        assert!(quote(ItemType::Crypto, 0.0).validate().is_err());
        assert!(quote(ItemType::Crypto, f64::NAN).validate().is_err());
    }
}
