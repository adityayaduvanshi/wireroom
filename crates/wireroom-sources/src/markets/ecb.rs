//! ECB euro foreign exchange reference rates (`type: forex_ecb`).
//!
//! The ECB publishes one set of rates per working day (around 16:00 CET), all against the euro.
//! The adapter reads the last 90 days (`eurofxref-hist-90d.xml`), crosses the rates into the
//! configured pairs (`USDJPY` = JPY per EUR / USD per EUR) and reports the change against the
//! previous publication. If the ECB is unreachable it falls back to a Frankfurter-compatible API
//! (same ECB data; latest day only, so without change).
//!
//! Options: `pairs` (six-letter pairs such as `EURUSD`, `USDJPY`), `fallback_url` (default
//! `https://api.frankfurter.dev/v1/latest?base=EUR`; empty to disable).

use std::collections::BTreeMap;

use async_trait::async_trait;
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::Deserialize;
use time::{Date, OffsetDateTime, Time};
use url::Url;
use wireroom_core::{CurrencyCode, ItemType, RawItem, SourceId, SourceSnapshot, Symbol};

use super::{Observation, SymbolSpec, change_from, make_quote, quote_raw};
use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::{Source, SourceKind, SourceState};

const ECB: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-hist-90d.xml";
const FRANKFURTER: &str = "https://api.frankfurter.dev/v1/latest?base=EUR";

fn default_fallback() -> String {
    FRANKFURTER.into()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    pairs: Vec<String>,
    #[serde(default = "default_fallback")]
    fallback_url: String,
}

/// Rates per EUR by publication date (newest last).
type Rates = BTreeMap<Date, BTreeMap<String, f64>>;

/// ECB forex source.
pub struct EcbSource {
    id: SourceId,
    url: Url,
    fallback: Option<Url>,
    pairs: Vec<(String, String)>,
    snapshot: SourceSnapshot,
}

impl EcbSource {
    /// Builds the adapter (`url` overrides the ECB URL).
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let options: Options = crate::events::parse_options(def, "forex_ecb")?;
        let mut pairs = Vec::new();
        for p in &options.pairs {
            let p = p.trim().to_ascii_uppercase();
            if p.len() != 6 || !p.bytes().all(|b| b.is_ascii_uppercase()) {
                return Err(crate::events::definition_error(
                    def,
                    &format!("pair `{p}` must be two ISO 4217 codes, e.g. EURUSD"),
                ));
            }
            pairs.push((p[..3].to_owned(), p[3..].to_owned()));
        }
        if pairs.is_empty() {
            return Err(crate::events::definition_error(
                def,
                "pairs must not be empty",
            ));
        }
        let fallback = if options.fallback_url.trim().is_empty() {
            None
        } else {
            Some(
                Url::parse(&options.fallback_url)
                    .map_err(|e| crate::events::definition_error(def, &e.to_string()))?,
            )
        };
        Ok(Self {
            id: def.id.clone(),
            url: crate::events::url_or(def, ECB)?,
            fallback,
            pairs,
            snapshot: def.snapshot(),
        })
    }
}

/// Parses the ECB envelope: `<Cube time="…"><Cube currency="USD" rate="1.07"/>…</Cube>`.
pub fn parse_ecb(body: &[u8]) -> Result<Rates, SourceError> {
    let mut reader = Reader::from_reader(body);
    let mut rates = Rates::new();
    let mut current: Option<Date> = None;
    let mut buf = Vec::new();
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| SourceError::new(ErrorKind::Parse, format!("invalid ECB XML: {e}")))?;
        match &event {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == "Cube" => {
                let mut time = None;
                let mut currency = None;
                let mut rate = None;
                for a in e.attributes().flatten() {
                    let value = a.value.to_string();
                    match a.key.local_name().as_ref() {
                        "time" => {
                            time = Date::parse(
                                &value,
                                time::macros::format_description!("[year]-[month]-[day]"),
                            )
                            .ok();
                        }
                        "currency" => currency = Some(value),
                        "rate" => {
                            rate = value
                                .parse::<f64>()
                                .ok()
                                .filter(|r| r.is_finite() && *r > 0.0);
                        }
                        _ => {}
                    }
                }
                if let Some(t) = time {
                    current = Some(t);
                }
                if let (Some(day), Some(c), Some(r)) = (current, currency, rate) {
                    rates.entry(day).or_default().insert(c, r);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if rates.is_empty() {
        return Err(SourceError::new(
            ErrorKind::Parse,
            "no rates in ECB response",
        ));
    }
    Ok(rates)
}

/// Parses a Frankfurter `latest` response.
pub fn parse_frankfurter(body: &[u8]) -> Result<Rates, SourceError> {
    let doc: serde_json::Value = crate::events::json(body)?;
    let day = doc
        .get("date")
        .and_then(|v| v.as_str())
        .and_then(|d| {
            Date::parse(d, time::macros::format_description!("[year]-[month]-[day]")).ok()
        })
        .ok_or_else(|| SourceError::new(ErrorKind::Parse, "no date"))?;
    let rates: BTreeMap<String, f64> = doc
        .get("rates")
        .and_then(serde_json::Value::as_object)
        .map_or_default(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_f64().map(|r| (k.clone(), r)))
                .collect()
        });
    Ok([(day, rates)].into())
}

fn cross(day: &BTreeMap<String, f64>, base: &str, quote: &str) -> Option<f64> {
    let per_eur = |c: &str| {
        if c == "EUR" {
            Some(1.0)
        } else {
            day.get(c).copied()
        }
    };
    Some(per_eur(quote)? / per_eur(base)?)
}

impl EcbSource {
    fn quotes(
        &self,
        rates: &Rates,
        ctx: &FetchContext,
        fetched_at: OffsetDateTime,
    ) -> Vec<RawItem> {
        let mut days = rates.iter().rev();
        let Some((latest_day, latest)) = days.next() else {
            return Vec::new();
        };
        let previous = days.next().map(|(_, r)| r);
        // Published around 16:00 CET.
        let ts = latest_day
            .with_time(Time::from_hms(15, 0, 0).unwrap_or(Time::MIDNIGHT))
            .assume_utc();
        let mut items = Vec::new();
        for (base, quote) in &self.pairs {
            let Some(price) = cross(latest, base, quote) else {
                continue;
            };
            let (change, change_pct) =
                change_from(price, previous.and_then(|p| cross(p, base, quote)));
            let Ok(symbol) = Symbol::parse(&format!("{base}{quote}")) else {
                continue;
            };
            let spec = SymbolSpec {
                symbol,
                name: Some(format!("{base}/{quote} (ECB reference rate)")),
                exchange: Some("FX".into()),
                kind: ItemType::Forex,
                currency: CurrencyCode::parse(quote).ok(),
            };
            let q = make_quote(
                &spec,
                Observation {
                    price,
                    change,
                    change_pct,
                    volume: None,
                    ts,
                },
                &self.snapshot,
                "ecb",
                ctx.calendar(),
            );
            if q.validate().is_ok() {
                items.push(quote_raw(q, &self.snapshot, fetched_at));
            }
        }
        items
    }
}

#[async_trait]
impl Source for EcbSource {
    fn id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Poll
    }

    async fn poll(
        &self,
        ctx: &FetchContext,
        state: &mut SourceState,
    ) -> Result<Vec<RawItem>, SourceError> {
        let rates = match crate::events::fetch_conditional(ctx, &self.url, state).await {
            Ok(None) => return Ok(Vec::new()),
            Ok(Some(body)) => parse_ecb(&body)?,
            Err(e) => {
                let Some(fallback) = &self.fallback else {
                    return Err(e);
                };
                tracing::info!(source = %self.id, error = %e, "ECB unavailable; using the fallback");
                parse_frankfurter(&crate::events::fetch_plain(ctx, fallback, state).await?)?
            }
        };
        let items = self.quotes(&rates, ctx, OffsetDateTime::now_utc());
        Ok(crate::events::keep_new(items, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::tests::{ctx, test_config};
    use crate::markets::test_support::definition;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gesmes:Envelope xmlns:gesmes="http://www.gesmes.org/xml/2002-08-01" xmlns="http://www.ecb.int/vocabulary/2002-08-01/eurofxref">
  <gesmes:subject>Reference rates</gesmes:subject>
  <Cube>
    <Cube time="2026-12-14"><Cube currency="USD" rate="1.0754"/><Cube currency="JPY" rate="174.07"/><Cube currency="GBP" rate="0.8301"/></Cube>
    <Cube time="2026-12-11"><Cube currency="USD" rate="1.0700"/><Cube currency="JPY" rate="173.00"/><Cube currency="GBP" rate="0.8300"/></Cube>
  </Cube>
</gesmes:Envelope>"#;

    #[test]
    fn crosses_rates_into_pairs() {
        let def = definition(
            "forex_ecb",
            None,
            serde_json::json!({"pairs": ["EURUSD", "USDJPY", "GBPUSD", "USDXXX"]}),
        );
        let source = EcbSource::from_definition(&def).unwrap();
        let rates = parse_ecb(XML.as_bytes()).unwrap();
        assert_eq!(rates.len(), 2);
        let items = source.quotes(&rates, &ctx(test_config()), OffsetDateTime::now_utc());
        assert_eq!(items.len(), 3, "unknown currency skipped");
        let usdjpy = items[1].quote.as_ref().unwrap();
        assert_eq!(usdjpy.market.symbol.as_str(), "USDJPY");
        assert!((usdjpy.market.price - 174.07 / 1.0754).abs() < 1e-9);
        assert!(usdjpy.market.change.is_some());
        assert_eq!(usdjpy.kind, ItemType::Forex);
        assert_eq!(usdjpy.ts.date().to_string(), "2026-12-14");
        assert!(
            EcbSource::from_definition(&definition(
                "forex_ecb",
                None,
                serde_json::json!({"pairs": ["EUR/USD"]})
            ))
            .is_err()
        );
    }

    #[test]
    fn frankfurter_fallback_format() {
        let rates = parse_frankfurter(br#"{"amount":1.0,"base":"EUR","date":"2026-12-14","rates":{"JPY":174.07,"USD":1.0754}}"#).unwrap();
        assert_eq!(rates.values().next().unwrap()["USD"], 1.0754);
    }
}
