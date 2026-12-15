# ADR-0016: Market data — providers, the quote fast path and the market calendar

Status: accepted (provider choice agreed with the project owner)

## Context

M5 asks for stock, index, forex, commodity and crypto quotes with a pluggable `QuoteProvider`
(Yahoo first, with fallbacks), live updates, candles from TimescaleDB and a market calendar. The
project respects robots.txt (§15) and uses no paid services.

## Decision

* **Providers.** Yahoo Finance's quote hosts (query1/query2), Stooq, Twelve Data, CoinGecko's API
  and api.binance.com disallow all automated agents in robots.txt, so they are not built. Stocks
  and ETFs come from **Finnhub** (free key, 60 requests/min, US listings) with **Alpha Vantage**
  (free key, 25 requests/day, own budget) as fallback, behind `QuoteProvider`; a provider that
  fails is skipped for the rest of the poll. Indices and commodities are followed through ETFs
  that track them, named as such. Crypto comes keyless from **Binance**'s market-data WebSocket
  (`data-stream.binance.vision`) and **Coinbase**'s `ticker` channel; forex from the **ECB**
  reference rates, crossed into any pair, with a Frankfurter-compatible fallback. Licensed feeds
  can be added as further providers.
* **Quotes are not items.** A raw item carrying a quote takes a fast path in the enricher: batched
  inserts (one transaction per batch, also advancing `quote_latest`) into the `quotes`
  hypertable, then a core-NATS publish on `quotes.<kind>.<symbol>`; the raw message is acked only
  after its batch is stored. Storing ticks as items would flood the item table, search and feeds.
* **TimescaleDB.** `quotes` is compressed after 7 days and kept 30 days; 1m/5m/1h/1d candles are
  continuous aggregates with refresh windows shorter than the retention, so candles outlive the
  raw data, and real-time aggregation includes the current bucket.
* **Live delivery.** A WebSocket/SSE subscription receives `update` frames only if its filter names
  a market type or ticker and nothing quotes lack (so news feeds never get ticks). Each
  connection's queue coalesces updates per symbol (`quote_coalesce`, 250 ms, latest wins)
  outside the item queue, so busy symbols cannot evict items.
* **Streams.** Stream sources run under an ingest supervisor holding a renewable lease per source
  (one replica each), reconnecting with backoff and jitter and an idle timeout; ingest also keeps
  at most one tick per symbol per `throttle` (2 s).
* **Calendar.** `config/markets.yaml` (sessions in local time, holidays, early closes, `always_open`
  for crypto, a weekly window for FX) evaluated with `jiff` (bundled tz database). It sets each
  quote's `market_state`, powers `/v1/markets`, and paces quote polling (fast in session, slow
  otherwise).

## Consequences

* Stock quotes need the operator's free Finnhub key; without keys that source is skipped and the
  dashboard says so. Finnhub's free plan has no non-US listings and no candle history: history is
  built from the observations Wireroom stores.
* Holidays are configured for 2026-2027 on NYSE, Nasdaq, LSE and Xetra; other exchanges report
  `holidays_configured: false` until they are added.
