//! Polled stock / ETF quotes (`type: quotes`) through a chain of providers.
//!
//! For each configured symbol the providers are tried in order; a provider that fails (rate limit,
//! outage) is skipped for the rest of the poll, so the next one takes over. Providers without
//! their API key are left out; with none left the source is skipped at startup.
//!
//! The poll interval follows the market calendar: the source's `min_interval` while any of its
//! exchanges is in a session (pre, regular or after hours), `max_interval` otherwise.
//!
//! Options:
//! * `providers`: order of `finnhub`, `alpha_vantage` (default both, in that order);
//! * `finnhub_key_env` (default `WIREROOM_FINNHUB_API_KEY`), `alpha_vantage_key_env` (default
//!   `WIREROOM_ALPHAVANTAGE_API_KEY`), `alpha_vantage_daily_budget` (default 20);
//! * `symbols`: list of `{symbol, name, exchange, kind, currency}`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use time::OffsetDateTime;
use url::Url;
use wireroom_core::{MarketState, RawItem, SourceId, SourceSnapshot};

use super::providers::{AlphaVantage, Finnhub, QuoteProvider, env_key};
use super::{SymbolSpec, make_quote, quote_raw};
use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::{Source, SourceKind, SourceState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProviderName {
    Finnhub,
    AlphaVantage,
}

fn default_providers() -> Vec<ProviderName> {
    vec![ProviderName::Finnhub, ProviderName::AlphaVantage]
}

fn default_finnhub_env() -> String {
    "WIREROOM_FINNHUB_API_KEY".into()
}

fn default_av_env() -> String {
    "WIREROOM_ALPHAVANTAGE_API_KEY".into()
}

fn default_av_budget() -> u32 {
    20
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default = "default_providers")]
    providers: Vec<ProviderName>,
    #[serde(default = "default_finnhub_env")]
    finnhub_key_env: String,
    #[serde(default = "default_av_env")]
    alpha_vantage_key_env: String,
    #[serde(default = "default_av_budget")]
    alpha_vantage_daily_budget: u32,
    symbols: Vec<SymbolSpec>,
}

/// Polled quotes source.
pub struct QuotesSource {
    id: SourceId,
    providers: Vec<Arc<dyn QuoteProvider>>,
    symbols: Vec<SymbolSpec>,
    snapshot: SourceSnapshot,
}

impl QuotesSource {
    /// Builds the adapter. `url` overrides the base URL of every provider (tests).
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let options: Options = crate::events::parse_options(def, "quotes")?;
        if options.symbols.is_empty() {
            return Err(crate::events::definition_error(
                def,
                "symbols must not be empty",
            ));
        }
        if let Some(bad) = options.symbols.iter().find(|s| !s.kind.is_market()) {
            return Err(crate::events::definition_error(
                def,
                &format!("symbol {}: kind must be a market type", bad.symbol),
            ));
        }
        let base = |default: &str| {
            def.url
                .clone()
                .map_or_else(|| Url::parse(default), Ok)
                .map_err(|e| crate::events::definition_error(def, &e.to_string()))
        };
        let mut providers: Vec<Arc<dyn QuoteProvider>> = Vec::new();
        let mut missing = Vec::new();
        for name in &options.providers {
            match name {
                ProviderName::Finnhub => match env_key(&options.finnhub_key_env) {
                    Some(key) => {
                        providers.push(Arc::new(Finnhub::new(&key, base(Finnhub::BASE)?)?));
                    }
                    None => missing.push(options.finnhub_key_env.clone()),
                },
                ProviderName::AlphaVantage => match env_key(&options.alpha_vantage_key_env) {
                    Some(key) => providers.push(Arc::new(AlphaVantage::new(
                        key,
                        base(AlphaVantage::BASE)?,
                        options.alpha_vantage_daily_budget,
                    ))),
                    None => missing.push(options.alpha_vantage_key_env.clone()),
                },
            }
        }
        if providers.is_empty() {
            return Err(SourceError::new(
                ErrorKind::MissingCredentials,
                format!(
                    "source {}: set {} (free API key) to enable it",
                    def.id,
                    missing.join(" or ")
                ),
            ));
        }
        Ok(Self {
            id: def.id.clone(),
            providers,
            symbols: options.symbols,
            snapshot: def.snapshot(),
        })
    }

    /// Builds the adapter with explicit providers (tests).
    pub fn with_providers(
        def: &SourceDefinition,
        providers: Vec<Arc<dyn QuoteProvider>>,
    ) -> Result<Self, SourceError> {
        let options: Options = crate::events::parse_options(def, "quotes")?;
        Ok(Self {
            id: def.id.clone(),
            providers,
            symbols: options.symbols,
            snapshot: def.snapshot(),
        })
    }
}

#[async_trait]
impl Source for QuotesSource {
    fn id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Poll
    }

    fn interval_hint(&self, ctx: &FetchContext, now: OffsetDateTime) -> Option<Duration> {
        let trading = self.symbols.iter().any(|s| {
            s.exchange
                .as_deref()
                .and_then(|x| ctx.calendar().state(x, now))
                .is_some_and(|state| state != MarketState::Closed)
        });
        // The scheduler clamps these to the source's poll bounds.
        Some(if trading {
            Duration::ZERO
        } else {
            Duration::MAX
        })
    }

    async fn poll(
        &self,
        ctx: &FetchContext,
        state: &mut SourceState,
    ) -> Result<Vec<RawItem>, SourceError> {
        let fetched_at = OffsetDateTime::now_utc();
        let mut down: HashSet<&'static str> = HashSet::new();
        let mut first_error: Option<SourceError> = None;
        let mut items = Vec::new();
        for spec in &self.symbols {
            for provider in &self.providers {
                if down.contains(provider.name()) {
                    continue;
                }
                match provider.quote(ctx, spec).await {
                    Ok(Some(obs)) => {
                        let quote =
                            make_quote(spec, obs, &self.snapshot, provider.name(), ctx.calendar());
                        if quote.validate().is_ok() {
                            items.push(quote_raw(quote, &self.snapshot, fetched_at));
                        }
                        break;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        tracing::info!(source = %self.id, provider = provider.name(), error = %e, "quote provider failed; trying the next one");
                        down.insert(provider.name());
                        first_error.get_or_insert(e);
                    }
                }
            }
        }
        if items.is_empty()
            && let Some(e) = first_error
        {
            return Err(e);
        }
        state.last_status = Some(200);
        Ok(crate::events::keep_new(items, state))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::fetch::tests::{ctx, test_config};
    use crate::markets::Observation;
    use crate::markets::test_support::definition;
    use crate::source::SeenSet;

    struct Fake {
        name: &'static str,
        fail: bool,
        calls: AtomicU32,
    }

    #[async_trait]
    impl QuoteProvider for Fake {
        fn name(&self) -> &'static str {
            self.name
        }

        async fn quote(
            &self,
            _ctx: &FetchContext,
            symbol: &SymbolSpec,
        ) -> Result<Option<Observation>, SourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Err(SourceError::new(ErrorKind::RateLimited, "HTTP 429"));
            }
            Ok((symbol.symbol.as_str() != "NOPE").then(|| Observation {
                price: 100.0,
                change: Some(1.0),
                change_pct: Some(1.0),
                volume: None,
                ts: OffsetDateTime::from_unix_timestamp(1_797_200_000).unwrap(),
            }))
        }
    }

    fn def() -> SourceDefinition {
        definition(
            "quotes",
            None,
            serde_json::json!({"symbols": [
                {"symbol": "AAPL", "name": "Apple", "exchange": "XNAS"},
                {"symbol": "NOPE"},
                {"symbol": "SPY", "kind": "index", "name": "S&P 500 (SPY ETF)", "exchange": "XNYS"}
            ]}),
        )
    }

    fn state() -> SourceState {
        SourceState {
            seen: SeenSet::default(),
            seen_capacity: 100,
            ..SourceState::default()
        }
    }

    #[tokio::test]
    async fn falls_back_to_the_next_provider() {
        let primary = Arc::new(Fake {
            name: "primary",
            fail: true,
            calls: AtomicU32::new(0),
        });
        let backup = Arc::new(Fake {
            name: "backup",
            fail: false,
            calls: AtomicU32::new(0),
        });
        let source = QuotesSource::with_providers(
            &def(),
            vec![primary.clone() as Arc<dyn QuoteProvider>, backup.clone()],
        )
        .unwrap();
        let ctx = ctx(test_config());
        let mut st = state();
        let items = source.poll(&ctx, &mut st).await.unwrap();
        assert_eq!(items.len(), 2, "unknown symbol skipped");
        assert_eq!(
            primary.calls.load(Ordering::SeqCst),
            1,
            "failed once, then skipped"
        );
        let q = items[0].quote.as_ref().unwrap();
        assert_eq!(q.provider.as_deref(), Some("backup"));
        assert_eq!(q.name.as_deref(), Some("Apple"));
        assert_eq!(
            items[1].quote.as_ref().unwrap().kind,
            wireroom_core::ItemType::Index
        );
        // Same observation again: nothing new.
        assert_eq!(
            source.poll(&ctx, &mut st).await.unwrap(),
            [] as [wireroom_core::RawItem; 0]
        );
    }

    #[tokio::test]
    async fn all_providers_failing_fails_the_poll() {
        let source = QuotesSource::with_providers(
            &def(),
            vec![Arc::new(Fake {
                name: "only",
                fail: true,
                calls: AtomicU32::new(0),
            })],
        )
        .unwrap();
        let err = source
            .poll(&ctx(test_config()), &mut state())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::RateLimited);
    }

    #[test]
    fn missing_keys_skip_the_source() {
        let mut d = def();
        d.options["finnhub_key_env"] = "WIREROOM_TEST_NO_FINNHUB".into();
        d.options["alpha_vantage_key_env"] = "WIREROOM_TEST_NO_AV".into();
        let err = QuotesSource::from_definition(&d).err().unwrap();
        assert_eq!(err.kind, ErrorKind::MissingCredentials);
        assert!(err.message.contains("WIREROOM_TEST_NO_FINNHUB"));
    }
}
