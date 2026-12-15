# Sources

Sources are data, not code. Every file under `config/sources/` (searched recursively) holds a YAML
list of source definitions. With `sources.watch: true` (the default), `wireroom-ingest` notices file
changes within a few seconds and adds, updates or removes sources **without a restart**. A broken
edit is rejected and the previous definitions stay active, with an error in the logs and in
`wireroom_ingest_reloads_total{result="error"}`.

## Add a feed (no code change)

1. Append an entry to the matching file, e.g. `config/sources/by_country/europe_west.yaml`:

   ```yaml
   - id: example-news            # unique, a-z 0-9 - _ .
     type: rss                   # adapter; rss covers RSS 0.9x/1.0/2.0, Atom and JSON Feed
     name: "Example News"
     url: "https://example.com/rss.xml"
     defaults:
       language: de              # expected language (detection may override)
       category: politics        # optional; IPTC slug or alias (see /v1/taxonomy/categories)
       region: { country: DE }   # fills continent/subregion from the taxonomy
       scope: national           # local | national | international
     reliability_tier: 2         # 1 (wire services, public broadcasters) .. 5
     poll:                       # optional; defaults to fetch.poll
       min_interval: 5m
       max_interval: 1h
     enabled: true               # optional
   ```

2. Check it before deploying. This fetches and parses the feed once, respects robots.txt, and
   publishes nothing:

   ```bash
   cargo run -p wireroom-admin -- sources validate
   cargo run -p wireroom-admin -- sources check example-news
   ```

3. Save the file. A running ingest picks it up; first polls of new sources are spread over
   `fetch.poll.min_interval`.

## GDELT (`type: gdelt`)

`config/sources/gdelt.yaml` defines two sources on GDELT's 15-minute Global Knowledge Graph:
`feed: english` and `feed: translation` (65 languages). Each item is one article GDELT saw: title,
link, publisher and date (no summary). Options: `max_items` per 15-minute file (default 300),
`per_domain` per publisher (default 5). The publisher's domain is shown as the item's source name;
`source=gdelt-english` still filters them. See ADR-0014 (also: why there is no Google News adapter).

```yaml
- id: gdelt-english
  type: gdelt
  name: "GDELT - English-language news"
  reliability_tier: 4
  poll: { min_interval: 15m, max_interval: 15m }
  options: { feed: english, max_items: 150, per_domain: 3 }
```

## World events

`config/sources/world_events.yaml` defines the event sources; `config/layers.yaml` the map layers
that show them. Adding a layer for an existing adapter is a YAML change (no code, no dashboard
change): give it an `id`, a `filter` and `style`.

| Type | Source | Notes |
|---|---|---|
| `usgs_earthquakes` | USGS GeoJSON summary feeds | `feed` (default `2.5_day`), `min_magnitude` |
| `gdacs` | GDACS event list | robots.txt: 04:00-06:45 UTC, 1 request/min, so it refreshes daily |
| `nasa_eonet` | NASA EONET natural events | groups observations into tracks; `exclude_categories` |
| `nasa_firms` | NASA FIRMS active fires | needs a free MAP_KEY in `WIREROOM_FIRMS_MAP_KEY` (skipped without); gridded cells |
| `weather_alerts` | MeteoAlarm (Europe, CC BY 4.0) | `provider: meteoalarm`, `countries`, `min_severity` |
| `opensky` | OpenSky Network | anonymous credits: poll every 20 min; `bbox`, `max_aircraft`, `stale_after` |

Each adapter emits revisions of the same event (new magnitude, alert level, position) as updates of
one item. Not used: api.weather.gov (its robots.txt disallows all agents). See ADR-0015.

## Markets

`config/sources/markets.yaml` and `crypto.yaml` define the market sources; `config/markets.yaml`
the exchanges (sessions in local time, holidays, early closes). Quotes skip the item pipeline:
the enricher writes them to the `quotes` hypertable in batches and publishes live updates.

| Type | Source | Notes |
|---|---|---|
| `quotes` | Finnhub, then Alpha Vantage | free keys `WIREROOM_FINNHUB_API_KEY` / `WIREROOM_ALPHAVANTAGE_API_KEY` (skipped without); `symbols` list; polls at `min_interval` while a symbol's exchange is in session, else `max_interval` |
| `binance_ws` | Binance public market data (`data-stream.binance.vision`) | stream; `symbols`, `throttle` (2 s), `idle` |
| `coinbase_ws` | Coinbase Exchange `ticker` channel | stream; `symbols` (product ids), `throttle`, `idle` |
| `forex_ecb` | ECB reference rates (Frankfurter fallback) | `pairs` such as `USDJPY`, crossed from the euro rates |

Stream sources run on one ingest replica at a time (a lease in `source_state`), reconnect with
exponential backoff and jitter, and treat a silent connection as dead. A symbol entry is
`{ symbol, name, exchange, kind, currency }` (`kind`: `quote`, `index`, `commodity`, `crypto`,
`forex`). Per-domain request budgets can be raised for an API's plan under
`fetch.per_domain.overrides` (Finnhub: 50/min). Yahoo Finance, Stooq and Twelve Data are not
used: their robots.txt disallows automated agents (ADR-0016).

## Source health

```bash
cargo run -p wireroom-admin -- sources list            # all sources
cargo run -p wireroom-admin -- sources list --problems # degraded / circuit_open / pending
```

| Status | Meaning |
|---|---|
| `ok` | last poll succeeded |
| `degraded` | recent failures; retries back off exponentially from `min_interval` |
| `circuit_open` | `fetch.circuit_breaker.failure_threshold` failures in a row; parked for `cooldown` |
| `pending` | not polled yet |
| `disabled` | `enabled: false` |

Prometheus: `wireroom_ingest_polls_total{source,outcome,error_kind}`,
`wireroom_ingest_fetch_seconds{source}`, `wireroom_ingest_items_total{source}`,
`wireroom_ingest_last_success_timestamp_seconds{source}`, `wireroom_ingest_circuit_open{source}`.

## How polling works

* **Distributed scheduling**: each ingest replica claims due sources from `source_state` with
  `FOR UPDATE SKIP LOCKED` and a lease (`ingest.lease`), so replicas never poll the same source at
  the same time (ADR-0007).
* **Adaptive interval**: halves while a feed produces new items, grows by 50% while it is quiet,
  always between `min_interval` and `max_interval`.
* **Politeness**: honest `User-Agent` with `fetch.contact_url`; robots.txt (cached per host,
  RFC 9309: unreachable means disallow); per-domain rate limit shared across replicas via Redis and
  a per-domain concurrency cap; conditional requests (`ETag` / `If-Modified-Since`); retries only
  for timeouts, 429 and 5xx, with exponential backoff, jitter and `Retry-After`.
* **No duplicates**: recently seen entry ids are kept per source; every raw item carries a
  `Nats-Msg-Id`; the enricher upserts by canonical-URL and GUID keys.

## Add a source type (code change)

1. Create `crates/wireroom-sources/src/<type>.rs` with a struct implementing `wireroom_sources::Source`:
   * `kind()` returns `SourceKind::Poll` or `SourceKind::Stream`;
   * `poll()` uses the shared `FetchContext` (never your own HTTP client, so robots.txt and rate
     limits apply) and returns only new `RawItem`s, updating `SourceState`;
   * `stream()` (stream sources) pushes into the given channel until cancelled.
2. Read adapter-specific settings from `definition.options` (JSON), validated in the constructor.
3. Register a factory in `registry::builtin_factories()` under the new `type` name.
4. Add `wiremock` fixture tests (no live network in CI) and document the options here.

## Seed list

The repository ships 293 verified feeds (68 countries, 32 languages), grouped by country/region in
`config/sources/by_country/`, by topic in `config/sources/topics/`, and international
broadcasters in `config/sources/global_broadcasters.yaml`. Each was fetched and parsed with
`wireroom-admin sources check` before inclusion; feeds whose robots.txt disallows automated access,
which returned 403/404, or which were not valid feeds were left out.
