//! Binance spot tickers (`type: binance_ws`): the public market-data WebSocket
//! (`data-stream.binance.vision`, no key), 24-hour rolling mini tickers per symbol.
//!
//! Options:
//! * `symbols`: list of `{symbol, name, currency}` (e.g. `BTCUSDT`);
//! * `throttle`: at most one quote per symbol per interval (default `2s`);
//! * `idle`: reconnect after this long without a frame (default `60s`).

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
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

const STREAM: &str = "wss://data-stream.binance.vision/stream";

fn default_throttle() -> HumanDuration {
    HumanDuration::new(Duration::from_secs(2))
}

fn default_idle() -> HumanDuration {
    HumanDuration::new(Duration::from_secs(60))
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

/// Binance stream source.
pub struct BinanceSource {
    id: SourceId,
    url: Url,
    symbols: Vec<SymbolSpec>,
    throttle: Duration,
    idle: Duration,
    snapshot: SourceSnapshot,
}

impl BinanceSource {
    /// Builds the adapter (`url` overrides the stream base URL).
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let mut options: Options = crate::events::parse_options(def, "binance_ws")?;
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
        let mut url = crate::events::url_or(def, STREAM)?;
        let streams: Vec<String> = options
            .symbols
            .iter()
            .map(|s| format!("{}@miniTicker", s.symbol.as_str().to_lowercase()))
            .collect();
        url.query_pairs_mut()
            .append_pair("streams", &streams.join("/"));
        Ok(Self {
            id: def.id.clone(),
            url,
            symbols: options.symbols,
            throttle: options.throttle.get(),
            idle: options.idle.get(),
            snapshot: def.snapshot(),
        })
    }
}

struct Binance<'a> {
    symbols: &'a [SymbolSpec],
    snapshot: &'a SourceSnapshot,
    calendar: &'a MarketCalendar,
}

impl Protocol for Binance<'_> {
    fn hello(&self) -> Vec<String> {
        Vec::new()
    }

    fn parse(&self, text: &str) -> Result<Vec<Quote>, SourceError> {
        let frame: serde_json::Value = serde_json::from_str(text)
            .map_err(|e| SourceError::new(ErrorKind::Parse, e.to_string()))?;
        let data = frame.get("data").unwrap_or(&frame);
        if data.get("e").and_then(|v| v.as_str()) != Some("24hrMiniTicker") {
            return Ok(Vec::new());
        }
        let Some(symbol) = data.get("s").and_then(|v| v.as_str()) else {
            return Ok(Vec::new());
        };
        let Some(spec) = self
            .symbols
            .iter()
            .find(|s| s.symbol.as_str().eq_ignore_ascii_case(symbol))
        else {
            return Ok(Vec::new());
        };
        let Some(price) = num(data.get("c")) else {
            return Ok(Vec::new());
        };
        let (change, change_pct) = change_from(price, num(data.get("o")));
        let ts = data
            .get("E")
            .and_then(serde_json::Value::as_i64)
            .and_then(crate::events::from_millis)
            .unwrap_or_else(time::OffsetDateTime::now_utc);
        Ok(vec![make_quote(
            spec,
            Observation {
                price,
                change,
                change_pct,
                volume: num(data.get("v")),
                ts,
            },
            self.snapshot,
            "binance",
            self.calendar,
        )])
    }
}

#[async_trait]
impl Source for BinanceSource {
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
            "binance_ws streams",
        ))
    }

    async fn stream(
        &self,
        ctx: &FetchContext,
        tx: RawItemSink,
        cancel: CancellationToken,
    ) -> Result<(), SourceError> {
        let protocol = Binance {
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
    fn parses_mini_tickers_and_builds_the_url() {
        let def = definition(
            "binance_ws",
            None,
            serde_json::json!({"symbols": [{"symbol": "BTCUSDT", "name": "Bitcoin / Tether"}]}),
        );
        let source = BinanceSource::from_definition(&def).unwrap();
        assert_eq!(
            source.url.as_str(),
            "wss://data-stream.binance.vision/stream?streams=btcusdt%40miniTicker"
        );
        let cal = MarketCalendar::default();
        let snap = snapshot();
        let p = Binance {
            symbols: &source.symbols,
            snapshot: &snap,
            calendar: &cal,
        };
        let frame = r#"{"stream":"btcusdt@miniTicker","data":{"e":"24hrMiniTicker","E":1797200000000,"s":"BTCUSDT","c":"45632.05","o":"45000.00","h":"46000","l":"44000","v":"1234.5","q":"56000000"}}"#;
        let quotes = p.parse(frame).unwrap();
        assert_eq!(quotes.len(), 1);
        let q = &quotes[0];
        assert_eq!(q.kind, ItemType::Crypto);
        assert!((q.market.change.unwrap() - 632.05).abs() < 1e-6);
        assert_eq!(
            q.market.market_state,
            Some(wireroom_core::MarketState::Continuous)
        );
        assert_eq!(q.ts.unix_timestamp(), 1_797_200_000);
        assert_eq!(
            p.parse(r#"{"result":null,"id":1}"#).unwrap(),
            [] as [wireroom_core::Quote; 0]
        );
        assert!(p.parse("not json").is_err());
    }
}
