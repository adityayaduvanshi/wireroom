//! Coinbase Exchange tickers (`type: coinbase_ws`): the public `ticker` channel of
//! `ws-feed.exchange.coinbase.com` (no key).
//!
//! Options: `symbols` (product ids such as `BTC-USD`), `throttle` (default `2s`), `idle`
//! (default `120s`).

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio_util::sync::CancellationToken;
use url::Url;
use wireroom_config::HumanDuration;
use wireroom_core::{ItemType, MarketCalendar, Quote, RawItem, SourceId, SourceSnapshot};

use super::ws::{self, Protocol, StreamConfig};
use super::{Observation, SymbolSpec, change_from, make_quote, num};
use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::{RawItemSink, Source, SourceKind, SourceState};

const FEED: &str = "wss://ws-feed.exchange.coinbase.com";

fn default_throttle() -> HumanDuration {
    HumanDuration::new(Duration::from_secs(2))
}

fn default_idle() -> HumanDuration {
    HumanDuration::new(Duration::from_secs(120))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    symbols: Vec<SymbolSpec>,
    #[serde(default = "default_throttle")]
    throttle: HumanDuration,
    #[serde(default = "default_idle")]
    idle: HumanDuration,
}

/// Coinbase stream source.
pub struct CoinbaseSource {
    id: SourceId,
    url: Url,
    symbols: Vec<SymbolSpec>,
    throttle: Duration,
    idle: Duration,
    snapshot: SourceSnapshot,
}

impl CoinbaseSource {
    /// Builds the adapter (`url` overrides the feed URL).
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let mut options: Options = crate::events::parse_options(def, "coinbase_ws")?;
        if options.symbols.is_empty() {
            return Err(crate::events::definition_error(
                def,
                "symbols must not be empty",
            ));
        }
        for s in &mut options.symbols {
            s.kind = ItemType::Crypto;
            s.exchange.get_or_insert_with(|| "CRYPTO".into());
        }
        Ok(Self {
            id: def.id.clone(),
            url: crate::events::url_or(def, FEED)?,
            symbols: options.symbols,
            throttle: options.throttle.get(),
            idle: options.idle.get(),
            snapshot: def.snapshot(),
        })
    }
}

struct Coinbase<'a> {
    symbols: &'a [SymbolSpec],
    snapshot: &'a SourceSnapshot,
    calendar: &'a MarketCalendar,
}

impl Protocol for Coinbase<'_> {
    fn hello(&self) -> Vec<String> {
        let products: Vec<&str> = self.symbols.iter().map(|s| s.symbol.as_str()).collect();
        vec![
            serde_json::json!({"type": "subscribe", "product_ids": products, "channels": ["ticker"]})
                .to_string(),
        ]
    }

    fn parse(&self, text: &str) -> Result<Vec<Quote>, SourceError> {
        let frame: serde_json::Value = serde_json::from_str(text)
            .map_err(|e| SourceError::new(ErrorKind::Parse, e.to_string()))?;
        match frame.get("type").and_then(|v| v.as_str()) {
            Some("ticker") => {}
            Some("error") => {
                return Err(SourceError::new(
                    ErrorKind::Client,
                    format!(
                        "coinbase: {}",
                        frame
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("error")
                    ),
                ));
            }
            _ => return Ok(Vec::new()),
        }
        let Some(product) = frame.get("product_id").and_then(|v| v.as_str()) else {
            return Ok(Vec::new());
        };
        let Some(spec) = self
            .symbols
            .iter()
            .find(|s| s.symbol.as_str().eq_ignore_ascii_case(product))
        else {
            return Ok(Vec::new());
        };
        let Some(price) = num(frame.get("price")) else {
            return Ok(Vec::new());
        };
        let (change, change_pct) = change_from(price, num(frame.get("open_24h")));
        let ts = frame
            .get("time")
            .and_then(|v| v.as_str())
            .and_then(|t| OffsetDateTime::parse(t, &Rfc3339).ok())
            .unwrap_or_else(OffsetDateTime::now_utc);
        Ok(vec![make_quote(
            spec,
            Observation {
                price,
                change,
                change_pct,
                volume: num(frame.get("volume_24h")),
                ts,
            },
            self.snapshot,
            "coinbase",
            self.calendar,
        )])
    }
}

#[async_trait]
impl Source for CoinbaseSource {
    fn id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Stream
    }

    async fn poll(
        &self,
        _ctx: &FetchContext,
        _state: &mut SourceState,
    ) -> Result<Vec<RawItem>, SourceError> {
        Err(SourceError::new(
            ErrorKind::Unsupported,
            "coinbase_ws streams",
        ))
    }

    async fn stream(
        &self,
        ctx: &FetchContext,
        tx: RawItemSink,
        cancel: CancellationToken,
    ) -> Result<(), SourceError> {
        let protocol = Coinbase {
            symbols: &self.symbols,
            snapshot: &self.snapshot,
            calendar: ctx.calendar(),
        };
        let cfg = StreamConfig {
            id: &self.id,
            url: &self.url,
            snapshot: &self.snapshot,
            idle: self.idle,
            throttle: self.throttle,
        };
        ws::run(ctx, &cfg, &protocol, tx, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markets::test_support::{definition, snapshot};

    #[test]
    fn subscribes_and_parses_tickers() {
        let def = definition(
            "coinbase_ws",
            None,
            serde_json::json!({"symbols": [{"symbol": "BTC-USD", "currency": "USD"}]}),
        );
        let source = CoinbaseSource::from_definition(&def).unwrap();
        let cal = MarketCalendar::default();
        let snap = snapshot();
        let p = Coinbase {
            symbols: &source.symbols,
            snapshot: &snap,
            calendar: &cal,
        };
        assert!(p.hello()[0].contains(r#""product_ids":["BTC-USD"]"#));
        let frame = r#"{"type":"ticker","sequence":1,"product_id":"BTC-USD","price":"45650.10","open_24h":"44000","volume_24h":"8123.4","time":"2026-12-15T10:00:00.123456Z"}"#;
        let q = &p.parse(frame).unwrap()[0];
        assert_eq!(q.market.symbol.as_str(), "BTC-USD");
        assert_eq!(
            q.market
                .currency
                .as_ref()
                .map(wireroom_core::CurrencyCode::as_str),
            Some("USD")
        );
        assert!(q.market.change_pct.unwrap() > 3.7);
        assert_eq!(
            p.parse(r#"{"type":"subscriptions","channels":[]}"#)
                .unwrap(),
            [] as [wireroom_core::Quote; 0]
        );
        assert!(
            p.parse(r#"{"type":"error","message":"Failed to subscribe"}"#)
                .is_err()
        );
    }
}
