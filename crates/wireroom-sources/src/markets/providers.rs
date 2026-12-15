//! [`QuoteProvider`]s for polled stock / ETF quotes. Both need a free API key, read from an
//! environment variable; a provider without its key is left out of the chain.

use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderValue};
use time::OffsetDateTime;
use url::Url;

use super::{Observation, SymbolSpec, num};
use crate::error::{ErrorKind, SourceError};
use crate::fetch::{Conditional, FetchContext, Fetched};

/// One upstream quote API.
#[async_trait]
pub trait QuoteProvider: Send + Sync {
    /// Stable name (recorded with each quote).
    fn name(&self) -> &'static str;

    /// The latest observation of `symbol`; `Ok(None)` when the provider does not know it.
    async fn quote(
        &self,
        ctx: &FetchContext,
        symbol: &SymbolSpec,
    ) -> Result<Option<Observation>, SourceError>;
}

async fn body(
    ctx: &FetchContext,
    url: &Url,
    headers: &HeaderMap,
) -> Result<bytes::Bytes, SourceError> {
    match ctx
        .get_with_headers(url, &Conditional::default(), headers)
        .await?
    {
        Fetched::Body { body, .. } => Ok(body),
        Fetched::NotModified { .. } => Err(SourceError::new(
            ErrorKind::Other,
            "unexpected 304 without validators",
        )),
    }
}

/// The key from `env`, if set and usable.
pub(crate) fn env_key(env: &str) -> Option<String> {
    std::env::var(env)
        .ok()
        .map(|k| k.trim().to_owned())
        .filter(|k| {
            !k.is_empty()
                && k.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
}

/// Finnhub (<https://finnhub.io>): `/api/v1/quote`, key in the `X-Finnhub-Token` header. The free
/// plan covers US stocks and ETFs at 60 requests a minute.
pub struct Finnhub {
    base: Url,
    headers: HeaderMap,
}

impl Finnhub {
    /// Default API base.
    pub const BASE: &'static str = "https://finnhub.io/api/v1/";

    /// A provider using `key` against `base`.
    pub fn new(key: &str, base: Url) -> Result<Self, SourceError> {
        let mut headers = HeaderMap::new();
        let value = HeaderValue::from_str(key)
            .map_err(|_| SourceError::new(ErrorKind::Definition, "invalid Finnhub key"))?;
        headers.insert("x-finnhub-token", value);
        Ok(Self { base, headers })
    }
}

#[async_trait]
impl QuoteProvider for Finnhub {
    fn name(&self) -> &'static str {
        "finnhub"
    }

    async fn quote(
        &self,
        ctx: &FetchContext,
        symbol: &SymbolSpec,
    ) -> Result<Option<Observation>, SourceError> {
        let mut url = self
            .base
            .join("quote")
            .map_err(|e| SourceError::new(ErrorKind::Definition, e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("symbol", symbol.symbol.as_str());
        let doc: serde_json::Value = crate::events::json(&body(ctx, &url, &self.headers).await?)?;
        let (Some(price), t) = (
            num(doc.get("c")),
            doc.get("t").and_then(serde_json::Value::as_i64),
        ) else {
            return Err(SourceError::new(
                ErrorKind::Parse,
                "Finnhub quote without price",
            ));
        };
        // Unknown symbols come back as all zeros.
        if price <= 0.0 || t.unwrap_or(0) <= 0 {
            return Ok(None);
        }
        Ok(Some(Observation {
            price,
            change: num(doc.get("d")),
            change_pct: num(doc.get("dp")),
            volume: None,
            ts: t
                .and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok())
                .unwrap_or_else(OffsetDateTime::now_utc),
        }))
    }
}

/// Alpha Vantage (<https://www.alphavantage.co>): `GLOBAL_QUOTE`. The free plan allows 25 requests
/// a day, so it is a fallback with its own daily budget.
pub struct AlphaVantage {
    base: Url,
    key: String,
    daily_budget: u32,
    used: AtomicU32,
    day: AtomicI64,
}

impl AlphaVantage {
    /// Default API endpoint.
    pub const BASE: &'static str = "https://www.alphavantage.co/query";

    /// A provider using `key`, at most `daily_budget` requests a (UTC) day.
    pub fn new(key: String, base: Url, daily_budget: u32) -> Self {
        Self {
            base,
            key,
            daily_budget,
            used: AtomicU32::new(0),
            day: AtomicI64::new(0),
        }
    }

    fn take_budget(&self) -> bool {
        let today = OffsetDateTime::now_utc().unix_timestamp() / 86_400;
        if self.day.swap(today, Ordering::Relaxed) != today {
            self.used.store(0, Ordering::Relaxed);
        }
        self.used.fetch_add(1, Ordering::Relaxed) < self.daily_budget
    }

    fn redact(&self, mut e: SourceError) -> SourceError {
        // The key travels in the query string; keep it out of errors (they reach the health API).
        e.message = e.message.replace(&self.key, "<key>");
        e
    }
}

#[async_trait]
impl QuoteProvider for AlphaVantage {
    fn name(&self) -> &'static str {
        "alpha_vantage"
    }

    async fn quote(
        &self,
        ctx: &FetchContext,
        symbol: &SymbolSpec,
    ) -> Result<Option<Observation>, SourceError> {
        if !self.take_budget() {
            return Err(SourceError::new(
                ErrorKind::RateLimited,
                "Alpha Vantage daily budget used up",
            ));
        }
        let mut url = self.base.clone();
        url.query_pairs_mut()
            .append_pair("function", "GLOBAL_QUOTE")
            .append_pair("symbol", symbol.symbol.as_str())
            .append_pair("apikey", &self.key);
        let bytes = body(ctx, &url, &HeaderMap::new())
            .await
            .map_err(|e| self.redact(e))?;
        let doc: serde_json::Value = crate::events::json(&bytes)?;
        if doc.get("Note").is_some() || doc.get("Information").is_some() {
            return Err(SourceError::new(
                ErrorKind::RateLimited,
                "Alpha Vantage request limit reached",
            ));
        }
        let Some(q) = doc.get("Global Quote") else {
            return Err(SourceError::new(ErrorKind::Parse, "no Global Quote"));
        };
        let Some(price) = num(q.get("05. price")) else {
            return Ok(None);
        };
        Ok(Some(Observation {
            price,
            change: num(q.get("09. change")),
            change_pct: num(q.get("10. change percent")),
            volume: num(q.get("06. volume")),
            ts: OffsetDateTime::now_utc(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::tests::{ctx, test_config};
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    use wireroom_core::{ItemType, Symbol};

    fn spec(s: &str) -> SymbolSpec {
        SymbolSpec {
            symbol: Symbol::parse(s).unwrap(),
            name: None,
            exchange: Some("XNAS".into()),
            kind: ItemType::Quote,
            currency: None,
        }
    }

    #[tokio::test]
    async fn finnhub_quotes_and_unknown_symbols() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/robots.txt"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/quote"))
            .and(query_param("symbol", "AAPL"))
            .and(header("x-finnhub-token", "k123"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"c":231.5,"d":-1.25,"dp":-0.537,"h":233,"l":230,"o":232,"pc":232.75,"t":1797200000}"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/quote"))
            .and(query_param("symbol", "NOPE"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(
                    r#"{"c":0,"d":null,"dp":null,"h":0,"l":0,"o":0,"pc":0,"t":0}"#,
                ),
            )
            .mount(&server)
            .await;
        let ctx = ctx(test_config());
        let base = Url::parse(&format!("{}/api/v1/", server.uri())).unwrap();
        let finnhub = Finnhub::new("k123", base).unwrap();
        let obs = finnhub.quote(&ctx, &spec("AAPL")).await.unwrap().unwrap();
        assert!((obs.price - 231.5).abs() < 1e-9);
        assert_eq!(obs.change_pct, Some(-0.537));
        assert_eq!(obs.ts.unix_timestamp(), 1_797_200_000);
        assert!(finnhub.quote(&ctx, &spec("NOPE")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn alpha_vantage_quotes_limits_and_budget() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/robots.txt"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/query"))
            .and(query_param("symbol", "IBM"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"Global Quote":{"01. symbol":"IBM","05. price":"251.3000","06. volume":"3456789","09. change":"1.2000","10. change percent":"0.4798%"}}"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/query"))
            .and(query_param("symbol", "MSFT"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"Information":"Thank you for using Alpha Vantage! Our standard API rate limit is 25 requests per day."}"#,
            ))
            .mount(&server)
            .await;
        let ctx = ctx(test_config());
        let base = Url::parse(&format!("{}/query", server.uri())).unwrap();
        let av = AlphaVantage::new("secretkey".into(), base, 2);
        let obs = av.quote(&ctx, &spec("IBM")).await.unwrap().unwrap();
        assert_eq!(obs.change_pct, Some(0.4798));
        assert_eq!(obs.volume, Some(3_456_789.0));
        let err = av.quote(&ctx, &spec("MSFT")).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::RateLimited);
        let err = av.quote(&ctx, &spec("IBM")).await.unwrap_err();
        assert!(err.message.contains("budget"), "{err}");
        assert!(!err.message.contains("secretkey"));
    }
}
