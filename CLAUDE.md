# MASTER PROMPT — "Wireroom": Global Real-Time Intelligence, News & Markets Platform (Rust)

You are a senior Rust backend engineer and systems architect. Build a production-grade, horizontally scalable platform that collects **all kinds of news, world events and market data from around the world**, enriches, classifies and **geolocates** it, and serves it to many client web applications through a **rich filter API (REST)**, **real-time push (WebSocket + SSE)**, **GeoJSON map layers**, **AI briefs**, and an **MCP endpoint for AI agents**. Also build a **test dashboard** (world map + live feed + filters) that exercises the whole API.

Think of the end result as a "World Monitor"-style global situational-awareness system, but **API-first**: the Rust backend is the product, and the dashboard is one client of it. Build everything from scratch; do not copy code from other projects (several similar projects are AGPL-licensed).

**There is no authentication in this version.** All endpoints are open. Protect the system with per-IP rate limits, input limits, and network-level controls instead (§10).

Read this entire document before writing any code. Then follow the "How you must work" section exactly.

---

## 0. How you must work (rules for Claude Code)

1. **Plan first.** Before coding, create `PLAN.md` with: your understanding of the system, the workspace layout, the crate list with reasons, and the milestone checklist from §14. Keep it updated as you go (tick items off).
2. **Work milestone by milestone** (§14). Do not start a milestone until the previous one meets its acceptance criteria.
3. **After every milestone, run and pass:**
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
   - `cargo test --workspace --all-features`
   - `docker compose up -d` + a smoke test script (`scripts/smoke.sh`)
4. **No fake completeness.** Never leave `todo!()`, `unimplemented!()`, empty stubs, or "mock" logic presented as real. If something is deferred, record it in `PLAN.md` under "Deferred" with a reason.
5. **No `unwrap()` / `expect()` / `panic!` in non-test code** except for truly impossible states at startup, with a comment explaining why.
6. **Use current stable versions** of every crate. Check the latest version before adding a dependency; do not rely on memory. Prefer well-maintained crates with permissive licenses (MIT/Apache-2.0).
7. **Record decisions** as short ADRs in `docs/adr/NNNN-title.md` whenever you choose between real alternatives.
8. **Ask me before** making a change that contradicts this spec, adding a paid service, or adding a major new infrastructure component.
9. Keep commits small and meaningful, one logical change each, with conventional-commit messages (`feat:`, `fix:`, `refactor:`, `test:`, `docs:`, `chore:`).

---

## 1. Goals and non-goals

### Goals
- Ingest **international** content: general news across every topic, plus stock quotes, indices, forex, commodities, crypto, and optional extras (weather, social/community).
- **Zero paid third-party data services.** Only free/public sources and self-hosted open-source components.
- Normalize everything into **one unified `Item` schema** so one filter language works across all content types.
- **Filter by everything**: type, category, subcategory, tags, continent, subregion, country, state, city, language, source, entities (people/orgs/tickers), sentiment, importance, time range, full text.
- **Real-time delivery** to subscribed clients with the *same filter language* as REST.
- **Geospatial first**: every item that can be placed on a map gets coordinates; filter by bounding box or radius; serve map layers as GeoJSON.
- **World events as data layers**: earthquakes, wildfires, disasters, severe weather alerts, flights (and more via config), each as a toggleable layer.
- **Intelligence features**: AI-generated briefs (global / per region / per country / per topic) from a **local LLM**, story clustering, trending, and a per-country **Signal Index** (activity/risk score).
- **MCP server endpoint** so AI agents can query the platform.
- **Test dashboard**: a web UI with a world map, live feed, filters, layers, briefs, markets panel, and system-health panel.
- Serve **many client applications** with no auth: open API, fair use enforced by per-IP rate limits.
- **Robust**: retries, backoff, circuit breakers, idempotency, graceful shutdown, catch-up after disconnect.
- **Dynamic**: sources, classification rules, taxonomies, and limits are configuration/data, not code. Adding a new RSS feed must require zero code changes. Adding a new source *type* = implementing one trait.
- **Scalable**: every service stateless and horizontally scalable; communication via a message bus.
- **Professional**: clean architecture, full OpenAPI docs, observability, tests, CI, Docker.

### Non-goals (for now)
- **No authentication / API keys / user accounts.** Design code so auth can be added later as a `tower` layer without touching handlers (keep a no-op `ClientIdentity` extractor that currently derives identity from IP).
- The dashboard is a **testing and demo client**, not a polished consumer product: functional, clean, fast, but no user accounts, no theming system, no i18n beyond what the API returns.
- No republishing of full article bodies (copyright). Store and serve **title, short summary/excerpt, metadata, and canonical link** only. Full text may be extracted for *internal* classification and then discarded or stored privately, controlled by config.
- No trading, no financial advice features.

---

## 2. Tech stack (required unless an ADR justifies a change)

| Concern | Choice |
|---|---|
| Language | Rust (stable, edition 2021 or newer), Cargo workspace |
| Async runtime | `tokio` |
| HTTP / WebSocket server | `axum` (+ `axum` ws), `tower`, `tower-http` (trace, cors, compression, timeout, request-id, catch-panic) |
| HTTP client | `reqwest` with `rustls` |
| RSS/Atom | `feed-rs` |
| HTML parsing | `scraper`; readability-style extraction crate for article text |
| Headless browsing (fallback) | `chromiumoxide` and/or self-hosted Firecrawl HTTP API (optional adapter) |
| Message bus | **NATS JetStream** (`async-nats`) |
| Primary database | **PostgreSQL** + **TimescaleDB** (time-series: quotes, metrics) + **PostGIS** (geo queries) via `sqlx` (compile-time checked queries, migrations). Use an image that ships both extensions. |
| Search / faceted filtering | **Meilisearch** (`meilisearch-sdk`, use its `_geo` field for radius/bbox filtering), behind a `SearchIndex` trait so Tantivy can be swapped in |
| Geo | `geo`, `geojson` crates; PostGIS for server-side spatial queries |
| Local LLM (briefs) | **Ollama** HTTP API behind an `LlmProvider` trait (model configurable, e.g. a small instruct model); extractive no-LLM fallback |
| MCP | Streamable-HTTP MCP endpoint (use the official Rust MCP SDK if mature; otherwise implement the JSON-RPC protocol per the current spec) |
| Dashboard | **Vite + React + TypeScript**, **MapLibre GL JS** (open source) with free/self-hostable vector tiles (e.g. OpenFreeMap, or a self-hosted PMTiles file), TanStack Query for REST, native WebSocket client, typed API client generated from the OpenAPI spec |
| Cache / rate-limit state | **Redis** (`fred` or `deadpool-redis`) |
| Language detection | `lingua` (accuracy) with `whatlang` fallback (speed) |
| Translation (optional) | Self-hosted **LibreTranslate**, behind a `Translator` trait |
| Local ML (optional feature `ml`) | `ort` (ONNX Runtime) for multilingual classification / embeddings; or Ollama HTTP for zero-shot, behind a `Classifier` trait |
| Config | `figment` (YAML files + env overrides), validated at startup |
| Serialization | `serde`, `serde_json`, `serde_yaml` |
| IDs / time | `ulid` (sortable IDs), `time` or `chrono` (UTC everywhere) |
| Errors | `thiserror` in libraries, `anyhow` only in binaries' `main` |
| API docs | `utoipa` + Swagger UI / Scalar at `/docs` |
| Auth | **None in this version** (see §10) |
| Rate limiting | `governor` (per-IP for clients, per-source-domain for fetching) with Redis-backed counters for multi-instance |
| Observability | `tracing`, `tracing-subscriber` (JSON logs), `metrics` + `metrics-exporter-prometheus`, optional OpenTelemetry (OTLP) |
| Testing | `tokio::test`, `testcontainers`, `wiremock`, `insta` (snapshots), `proptest` |
| Load testing | `k6` script or `goose` |
| Supply chain | `cargo-deny`, `cargo-audit` |

---

## 3. Workspace layout

```
wireroom/
├── Cargo.toml                    # workspace, shared [workspace.dependencies], lints
├── rust-toolchain.toml
├── PLAN.md
├── README.md
├── docker-compose.yml            # postgres+timescale+postgis, nats, meilisearch, redis, ollama (profile), libretranslate (profile), firecrawl (profile), prometheus, grafana, dashboard
├── Dockerfile                    # multi-stage, cargo-chef caching, distroless/slim runtime, one image, many binaries
├── config/
│   ├── default.yaml
│   ├── development.yaml
│   ├── production.yaml
│   ├── sources/                  # one or more YAML files of source definitions (hot-reloadable)
│   │   ├── global_broadcasters.yaml
│   │   ├── by_country/*.yaml
│   │   ├── markets.yaml
│   │   └── crypto.yaml
│   ├── rules/
│   │   ├── categories.yaml       # keyword/regex rules -> category/subcategory/tags
│   │   └── entities/*.yaml       # company->ticker, people, orgs dictionaries
│   └── taxonomy/
│       ├── iptc_media_topics.yaml
│       ├── regions_m49.yaml
│       └── blocs.yaml            # EU, G20, ASEAN, GCC, NATO, ...
├── migrations/                   # sqlx migrations
├── crates/
│   ├── wireroom-core/               # domain types: Item, Filter, Taxonomy, Region, errors, traits. NO I/O.
│   ├── wireroom-config/             # config loading/validation, hot reload watcher
│   ├── wireroom-bus/                # NATS JetStream abstraction (publish/consume, subjects, DLQ)
│   ├── wireroom-storage/            # Postgres repositories (sqlx), Timescale quote storage
│   ├── wireroom-search/             # SearchIndex trait + Meilisearch impl (+ Tantivy impl later)
│   ├── wireroom-sources/            # Source trait + adapters (rss, google_news, gdelt, yahoo, binance_ws, coinbase_ws, reddit, searxng, firecrawl, html)
│   ├── wireroom-enrich/             # normalize, canonicalize URL, dedupe, lang detect, geo, entities, classify, sentiment, importance, translate, cluster
│   ├── wireroom-filter/             # Filter parsing/validation + compilers: -> SQL, -> Meili filter string, -> in-memory matcher
│   ├── wireroom-geo/                # gazetteer, geocoding of text to points, bbox/radius helpers, GeoJSON builders
│   ├── wireroom-intel/              # briefs (LLM + extractive fallback), trending, country Signal Index, anomaly detection
│   ├── wireroom-mcp/                # MCP server: tools/resources mapped onto the API
│   ├── wireroom-telemetry/          # tracing/metrics/OTel setup shared by all binaries
│   └── wireroom-testkit/            # fixtures, testcontainers helpers, fake sources
├── services/
│   ├── wireroom-ingest/             # binary: scheduler + fetchers -> publishes RawItem to bus
│   ├── wireroom-enricher/           # binary: consumes RawItem -> enriches -> stores -> indexes -> publishes Item
│   ├── wireroom-gateway/            # binary: REST + WebSocket + SSE API
│   ├── wireroom-intel-worker/       # binary: scheduled jobs (briefs, Signal Index, trending, retention)
│   └── wireroom-admin/              # binary: CLI for sources, reindex, backfill, DLQ replay (no HTTP admin exposed publicly)
├── dashboard/                    # Vite + React + TS test dashboard (see §13a)
├── scripts/
│   ├── smoke.sh
│   ├── seed_taxonomy.sh          # downloads/refreshes GeoNames, ISO, M49 data into config/taxonomy
│   └── loadtest/
├── docs/
│   ├── architecture.md           # diagrams (Mermaid) + data flow
│   ├── api.md                    # human guide to filters + WS protocol, with examples
│   ├── sources.md                # how to add a feed / a new source type
│   ├── operations.md             # deploy, scale, backup, runbooks
│   └── adr/
└── .github/workflows/ci.yml
```

Dependency rule: `wireroom-core` depends on nothing internal. Services depend on crates, never on each other. All I/O behind traits so it can be tested and swapped.

---

## 4. Data flow

```
[Sources] --poll/stream--> wireroom-ingest --RawItem--> NATS stream RAW
                                                        |
                                                        v
                                               wireroom-enricher (N replicas, queue group)
                                     normalize -> dedupe -> detect lang -> geo -> entities
                                     -> classify -> sentiment -> importance -> (translate) -> cluster
                                                        |
                           +----------------------------+-----------------------------+
                           v                            v                             v
                     Postgres (truth)            Meilisearch (filter/search)    NATS stream ITEMS
                                                                                subject: items.<type>.<continent>.<country>.<category>
                                                                                      |
                                                                                      v
                                                                         wireroom-gateway (N replicas)
                                                                    REST /v1/*  |  WS /v1/ws  |  SSE /v1/stream
                                                                                      |
                                                                              client web apps
```

- JetStream streams with explicit retention, max age, dedupe window (`Nats-Msg-Id` = content hash) and a **dead-letter stream** for messages that fail after N attempts.
- Enricher is **idempotent**: re-processing the same RawItem must not create duplicates (upsert on canonical URL hash / source+guid).
- Quotes/crypto ticks take a **fast path**: minimal enrichment, written to Timescale in batches, published immediately, with optional throttling/coalescing per symbol (e.g. at most one update per symbol per 250 ms per subscriber).

---

## 5. Unified data model (`wireroom-core`)

```rust
pub enum ItemType { News, Quote, Crypto, Forex, Commodity, Index, Weather, Social, Event }

/// For ItemType::Event (world-event layers). Extensible via config, not hardcoded beyond these defaults.
pub enum EventKind { Earthquake, Wildfire, Flood, Cyclone, Volcano, Drought, SevereWeather, Flight, Outage, Other(String) }

pub struct Item {
    pub id: Ulid,
    pub item_type: ItemType,
    pub title: String,
    pub summary: Option<String>,          // short excerpt only
    pub url: Option<Url>,                 // canonical
    pub image_url: Option<Url>,
    pub source: SourceRef,                // id, name, domain, country, tier/reliability
    pub published_at: OffsetDateTime,     // UTC
    pub ingested_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub language: LanguageCode,           // ISO 639-1
    pub translations: Vec<Translation>,   // { lang, title, summary }
    pub category: Option<CategoryId>,     // IPTC Media Topic id/slug
    pub subcategory: Option<CategoryId>,
    pub tags: Vec<String>,
    pub region: Region,                   // continent, subregion (UN M49), country (ISO 3166-1), state (ISO 3166-2), city, geoname_id
    pub scope: Option<GeoScope>,          // Local | National | International
    pub geo: Option<GeoPoint>,            // lat/lon (WGS84) — from source data, or geocoded from text (city/country centroid)
    pub geo_precision: Option<GeoPrecision>, // Exact | City | State | Country
    pub event: Option<EventData>,         // for Event items: kind, severity (0..=1 normalized + native e.g. magnitude), status, starts_at, ends_at, geometry (Point/Polygon as GeoJSON)
    pub entities: Entities,               // people, orgs, places, tickers
    pub sentiment: Option<f32>,           // -1.0..=1.0
    pub importance: f32,                  // 0.0..=1.0
    pub cluster_id: Option<Ulid>,         // same story across outlets/languages
    pub market: Option<MarketData>,       // for Quote/Crypto/Forex/Index: symbol, exchange, price, change, change_pct, volume, currency, market_state
    pub classification: ClassificationMeta, // which stage set each field + confidence (for debugging and quality)
    pub extra: serde_json::Value,         // source-specific fields, schema-less
}
```

Requirements:
- Every enum/code type validates on construction (newtype pattern). Invalid codes are rejected at the boundary.
- `Item` has a stable JSON representation (snapshot-tested with `insta`), versioned as API v1.
- `classification` records provenance per field: `source_default | rule | gazetteer | dictionary | ml`, with confidence.

### Taxonomies (data, not code; loaded at startup, stored in DB, exposed via API)
- **Categories**: IPTC Media Topics (hierarchical). Allow custom extra categories via config.
- **Regions**: UN M49 continents/subregions, ISO 3166-1 countries, ISO 3166-2 subdivisions, GeoNames cities (population ≥ configurable threshold).
- **Blocs**: EU, G7, G20, ASEAN, GCC, NATO, BRICS, AU, … defined in YAML as country lists; filterable as `bloc=EU`.
- **Languages**: ISO 639-1.

---

## 6. Sources (`wireroom-sources`) — dynamic, plugin-style

### Trait
```rust
#[async_trait]
pub trait Source: Send + Sync {
    fn id(&self) -> &SourceId;
    fn kind(&self) -> SourceKind;             // Poll or Stream
    /// Poll sources: fetch new items since last state.
    async fn poll(&self, ctx: &FetchContext, state: &mut SourceState) -> Result<Vec<RawItem>, SourceError>;
    /// Stream sources (WebSockets): run until cancelled, pushing items.
    async fn stream(&self, ctx: &FetchContext, tx: RawItemSink, cancel: CancellationToken) -> Result<(), SourceError>;
}
```
- A `SourceRegistry` builds instances from YAML using an adapter `type` field. Unknown types fail validation with a clear error.
- `SourceState` (ETag, Last-Modified, last seen GUIDs, cursor) persisted in Postgres.

### Source definition example (YAML)
```yaml
- id: bbc-world
  type: rss
  url: https://feeds.bbci.co.uk/news/world/rss.xml
  name: BBC News — World
  domain: bbc.co.uk
  defaults:
    item_type: news
    language: en
    category: politics            # optional; classifier may refine
    region: { country: GB }
    scope: international
  reliability_tier: 1
  poll:
    min_interval: 60s
    max_interval: 15m             # adaptive between these
  enabled: true
```

### Adapters to implement (in this order)
1. `rss` — generic RSS/Atom (covers most news).
2. `google_news` — Google News RSS by edition (`hl`, `gl`, `ceid`) and by topic/search query; generates many virtual sources from one config entry (matrix of countries × topics).
3. `gdelt` — GDELT 2.0 event/GKG/doc feeds (global, 100+ languages).
4. `yahoo_quotes` — Yahoo Finance unofficial JSON endpoints, batched symbols, crumb/cookie handling, aggressive caching and backoff. **Must be behind a `QuoteProvider` trait with pluggable fallbacks** (e.g. Stooq CSV, free-key providers like Finnhub/Alpha Vantage/Twelve Data if the user adds their own free key in config). Treat Yahoo as unreliable by design.
5. `binance_ws`, `coinbase_ws` — public crypto WebSocket streams, auto-reconnect with backoff, resubscribe, heartbeat.
6. `forex_ecb` — ECB reference rates (daily) + Frankfurter-compatible endpoint.
7. `reddit` — public JSON listings for configured subreddits.
8. `searxng` — on-demand search against a self-hosted SearXNG (JSON format enabled), also usable as a scheduled "query source".
9. `firecrawl` — optional adapter calling a self-hosted Firecrawl instance for pages without feeds / JS-heavy pages.
10. `html` — CSS-selector-based scraper defined fully in YAML (list selector, title/link/date selectors), with optional headless rendering via `chromiumoxide`.
11. `weather` — Open-Meteo for configured cities.

#### World-event layer adapters (free; each produces `ItemType::Event` with geometry)
12. `usgs_earthquakes` — USGS GeoJSON feeds (past hour/day, magnitude thresholds configurable).
13. `gdacs` — GDACS global disaster alerts (floods, cyclones, earthquakes, volcanoes, droughts) RSS/GeoJSON.
14. `nasa_eonet` — NASA EONET natural events (no key).
15. `nasa_firms` — NASA FIRMS active fires (requires a free MAP_KEY in config; adapter disabled if absent).
16. `weather_alerts` — official severe-weather alerts where freely available (e.g. US NWS API, MeteoAlarm feeds for Europe), as polygons.
17. `opensky` — OpenSky Network flight states (anonymous access is rate-limited; poll conservatively, coalesce, optional bbox per config).
18. Design so more layers (ship AIS, internet outages, power grid, etc.) can be added as new adapters + a layer definition in YAML.

Layers are defined in `config/layers.yaml` (id, name, item filter, style hints: icon, color, severity scale, default on/off, refresh interval) and exposed via `/v1/layers`, so the dashboard renders new layers with **no frontend code change**.

### Fetching robustness (shared `FetchContext`)
- One shared `reqwest::Client` with connection pooling, timeouts (connect/read/total), gzip/brotli, a proper identifying `User-Agent` with contact URL.
- **Respect `robots.txt`** (cached per domain) and each site's terms; configurable allow/deny lists.
- **Per-domain rate limiting** (`governor`) and concurrency caps, shared across replicas via Redis.
- Conditional requests (`ETag` / `If-Modified-Since`).
- Retries with exponential backoff + jitter for retryable errors only (timeouts, 429, 5xx); honor `Retry-After`.
- **Circuit breaker per source**: after N consecutive failures, open for a cool-down; expose state in health API.
- **Adaptive polling**: interval shrinks when a feed produces new items, grows when it doesn't, bounded by min/max; faster for market sources during exchange trading hours (per-exchange market calendar with time zones and holidays in config).
- **Distributed scheduling**: multiple ingest replicas must not double-poll. Use leases/locks (Redis or Postgres advisory locks) or consistent-hash partitioning of sources across replicas.
- Per-source metrics: fetch latency, success/error counts by error type, items/fetch, last success time.
- **Hot reload**: when files in `config/sources/` change (or via admin API), add/remove/update sources without restarting.

---

## 7. Enrichment pipeline (`wireroom-enrich`)

A pipeline of composable `Stage`s (trait), each pure-ish, individually testable, configurable on/off, with per-stage metrics and timeouts. A stage failure degrades gracefully (field left empty + logged), never drops the item, unless the stage is marked critical.

1. **Normalize** — trim/clean HTML entities, strip tracking params, canonicalize URL, parse dates robustly (many formats/time zones → UTC), clamp summary length.
2. **Dedupe** — exact: canonical URL hash and source GUID. Near-duplicate: SimHash/MinHash on normalized title (+ summary) within a time window; attaches to existing `cluster_id`.
3. **Language detection** — `lingua` with confidence; fall back to source default.
4. **Geo** — source coordinates if present (events) → gazetteer matching (GeoNames names/aliases in many languages, with disambiguation by population and source country) → fill continent/subregion/country/state/city; set `scope`, `geo` point (most specific place, centroid fallback) and `geo_precision`. Add small deterministic jitter for centroid-placed items so map markers don't stack exactly.
5. **Entities** — dictionary-based matching (companies→tickers, people, orgs) from YAML/DB; optional ML NER later.
6. **Classification** — layered: source defaults → YAML keyword/regex rules (multilingual) → optional `ml` feature multilingual classifier. Keep the highest-confidence result per field with provenance.
7. **Sentiment** — lexicon-based baseline (multilingual where possible); optional ML.
8. **Importance score** — configurable formula: source tier, cluster size (how many outlets cover it), recency, entity prominence, category weights.
9. **Translation** (optional) — translate title/summary to configured target languages (default `en`) via `Translator` trait (LibreTranslate impl), with caching in Redis and a budget/rate limit.
10. **Clustering** (optional `ml` feature) — multilingual embeddings to merge cross-language duplicates into one `cluster_id`.

After enrichment: upsert to Postgres (transaction), index to search (with retry/outbox), publish to `ITEMS` subject. Use the **transactional outbox pattern** (outbox table + relay) so DB, search, and bus never drift.

---

## 8. Filter language (`wireroom-filter`) — one grammar everywhere

A single `Filter` struct (serde) used by REST query params, REST JSON body (`POST /v1/items/search`), WebSocket subscriptions, SSE query params, and webhook subscriptions.

Supported fields (all optional, combinable; multi-value = OR within field, AND across fields):
`type, category, subcategory, tags, tags_all, continent, subregion, country, state, city, bloc, scope, lang, source, source_tier_max, entity, person, org, ticker, exchange, q (full text), sentiment_min, sentiment_max, importance_min, cluster_id, from, to, has_image, bbox (minLon,minLat,maxLon,maxLat), near (lat,lon,radius_km), has_geo, geo_precision, event_kind, severity_min, layer (shorthand for a layer's filter)`
plus negation for list fields (e.g. `exclude_category`, `exclude_source`, `exclude_country`).

Compilers:
- `Filter -> SQL` (sqlx query builder, parameterized only — **never** string-concatenated values),
- `Filter -> Meilisearch filter expression` (escaped),
- `Filter -> in-memory matcher` (for real-time fan-out).

**Property tests (`proptest`) must prove the in-memory matcher and the search/SQL compilers agree** on generated items and filters. Validate filters strictly: unknown fields, invalid codes, too many values, or excessive complexity → `400` with a precise problem detail.

---

## 9. API (`wireroom-gateway`)

### General
- Versioned under `/v1`. JSON. Errors as **RFC 9457 problem+json** with stable `type` URIs and a `request_id`.
- **Cursor pagination** (opaque, signed cursor), `limit` default 20 max 100.
- `ETag` / `If-None-Match` on GET where useful; `Cache-Control` headers.
- Compression, CORS (configurable allowed origins), request IDs, timeouts, body size limits, panic catcher.
- Full OpenAPI 3.1 via `utoipa`, served at `/openapi.json` and interactive docs at `/docs`.
- `/healthz` (liveness), `/readyz` (readiness: DB, NATS, search, Redis), `/metrics` (Prometheus, separate port).
- Graceful shutdown: stop accepting, drain WS with close frame + reconnect hint, finish in-flight requests.

### REST endpoints
```
GET  /v1/items                      # filter via query params, sort (-published_at | -importance | relevance), cursor
POST /v1/items/search               # same Filter as JSON body
GET  /v1/items/{id}
GET  /v1/clusters/{id}              # all items in a story cluster
GET  /v1/facets                     # counts per field for the given filter (category, subcategory, country, lang, source, ...)
GET  /v1/trending                   # top clusters by importance velocity, filterable
GET  /v1/quotes?symbols=AAPL,VOD.L  # latest quotes
GET  /v1/quotes/{symbol}/history?interval=1m|5m|1h|1d&from&to   # Timescale continuous aggregates
GET  /v1/markets                    # exchanges, trading hours, current state
GET  /v1/taxonomy/categories
GET  /v1/taxonomy/regions
GET  /v1/taxonomy/blocs
GET  /v1/languages
GET  /v1/sources                    # metadata + health
GET  /v1/geo/items?<filter>         # same filter, returns a GeoJSON FeatureCollection (for maps), with server-side clustering option (&cluster_zoom=N)
GET  /v1/layers                     # layer definitions from config/layers.yaml
GET  /v1/layers/{id}?bbox=&from=    # GeoJSON for one layer
GET  /v1/briefs?scope=global|continent|country|topic&key=IN|europe|technology   # latest AI brief + its source item ids
GET  /v1/briefs/{id}
GET  /v1/countries                  # all countries with current Signal Index + item counts (for choropleth)
GET  /v1/countries/{code}           # country profile: Signal Index history, top clusters, recent events, markets, brief
GET  /v1/system/status              # ingest/enrich/bus/search health, per-source health, consumer lag (powers dashboard health panel)
POST /v1/subscriptions/webhooks     # (milestone M7) filter + target URL + secret; HMAC-signed deliveries with retries
POST /mcp                           # MCP Streamable HTTP endpoint (§9a)
```
Admin operations (sources CRUD/enable/disable/test-fetch, reindex, backfill, DLQ replay) are **CLI only** (`wireroom-admin`) in this version, or an `/admin/*` router that binds **only to a separate internal port** (default `127.0.0.1`), never the public listener.

### WebSocket: `GET /v1/ws`
- No auth. Optional `?client=<name>` label for metrics/logging only.
- JSON text frames, protocol versioned (`"v": 1`).
- Besides item filters, clients can subscribe to channels: `{"op":"subscribe","id":"b","channel":"briefs","key":"global"}`, `channel: "signals"` (Signal Index changes), `channel: "system"` (health updates).

Client → server:
```json
{ "op": "subscribe",   "id": "eu-tech", "filter": { "continent": ["europe"], "category": ["technology"], "lang": ["en","de","fr"], "importance_min": 0.5 }, "translate_to": "en", "since": "01JF..." }
{ "op": "unsubscribe", "id": "eu-tech" }
{ "op": "list" }
{ "op": "ping", "ts": 1765560000 }
```
Server → client:
```json
{ "op": "subscribed", "id": "eu-tech" }
{ "op": "item",  "sub": ["eu-tech"], "data": { /* Item */ } }
{ "op": "update","sub": ["my-stocks"], "data": { /* Quote delta */ } }
{ "op": "error", "id": "eu-tech", "problem": { /* problem+json */ } }
{ "op": "pong",  "ts": 1765560000 }
{ "op": "reconnect", "after_ms": 2000 }   // server-initiated during deploys
```
Requirements:
- **Catch-up**: `since` (last received item id) replays missed items from Postgres (bounded window, configurable), then switches to live, with no gaps or duplicates at the boundary.
- **Efficient matching**: maintain an inverted index of subscriptions keyed by (`type`, `category`, `country`, `ticker`, wildcard) so each incoming item is evaluated only against candidate subscriptions. Benchmark it (`criterion`) with 100k subscriptions.
- **Backpressure**: bounded per-connection send queue; on overflow apply the configured policy (drop oldest + send `{"op":"lag","dropped":N}`, or disconnect slow consumer). Never let one slow client affect others.
- **Coalescing** for high-frequency quote/crypto updates per symbol per connection.
- Limits per IP (configurable): max connections, max subscriptions per connection, max filter complexity, messages/sec.
- Heartbeats (WS ping/pong) and idle timeouts.
- **Horizontal scaling**: each gateway replica consumes the `ITEMS` subjects it needs (derived from the union of its local subscriptions, using NATS subject wildcards), so replicas are stateless and can be added behind any load balancer without sticky sessions.

### SSE: `GET /v1/stream?<filter params>`
One-way equivalent for simple clients; supports `Last-Event-ID` for catch-up.

### 9a. MCP endpoint (`wireroom-mcp`)
Expose the platform to AI agents via MCP (Streamable HTTP at `/mcp`). Tools map directly onto existing services (no duplicate logic):
`search_items(filter)`, `get_item(id)`, `get_cluster(id)`, `trending(filter)`, `get_brief(scope,key)`, `country_profile(code)`, `get_quotes(symbols)`, `quote_history(symbol, interval, from, to)`, `list_layers()`, `layer_events(id, bbox, from)`, `list_taxonomy()`.
Tool inputs reuse the `Filter` JSON schema; outputs are compact JSON (cap result sizes). Include an MCP integration test.

### 9b. Intelligence (`wireroom-intel`, run by `wireroom-intel-worker`)
- **Briefs**: on a schedule (configurable, e.g. global every 30 min, continents hourly, top countries hourly, topics on demand), take the top clusters for the scope and ask the local LLM for a short neutral summary with bullet points, each bullet citing the item ids it came from. Strict prompt: summarize only the given items, no speculation. If the LLM is unavailable, produce an **extractive brief** (top headlines per cluster). Store briefs with model name, prompt version, input item ids. Push new briefs on the `briefs` WS channel.
- **Trending**: clusters ranked by growth velocity (items/hour vs. baseline) and source diversity.
- **Signal Index (per country, 0–100)**: transparent, configurable weighted blend of: news volume anomaly vs. 7/30-day baseline (z-score), share of negative sentiment, event severity in/near the country (from layers), category weights (e.g. conflict/disaster/unrest weigh more), and source diversity. Store as a Timescale time series; expose history; document the formula in `docs/signal-index.md` and show the component breakdown in the API so it's explainable. Label it clearly as an automated indicator, not an assessment.
- **Anomaly alerts**: when a country's index or a cluster's velocity crosses configured thresholds, publish on the `signals` channel.

---

## 10. Access & abuse protection (no auth)
- All public endpoints are open. Identity for limits = client IP (respect `X-Forwarded-For` only from configured trusted proxies).
- Per-IP rate limits and connection limits, backed by Redis so they are correct across replicas; return `429` with `Retry-After` and `RateLimit-*` headers. Defaults generous for local testing, configurable per environment.
- Strict input limits: query length, number of filter values, page size, WS message size and rate, request body size.
- CORS: configurable allowed origins (default `*` in development).
- Admin capabilities are never on the public listener (see §9).
- Keep the design auth-ready: a `ClientIdentity` extractor and a placeholder `tower` layer so adding API keys/JWT later touches no handlers.

---

## 11. Storage details
- **Postgres schemas/tables**: `items` (partitioned by month on `published_at`, with a PostGIS `geography(Point)` column + GiST index), `item_translations`, `clusters`, `events` geometry (PostGIS), `briefs`, `signal_index` (hypertable), `sources`, `source_state`, `source_health`, `webhooks`, `outbox`, taxonomy tables. GIN indexes on arrays/JSONB where used, B-tree on filter columns, indexes chosen from the actual query plans (`EXPLAIN ANALYZE` documented in `docs/`).
- **Timescale**: `quotes` hypertable (symbol, ts, price, volume, …) with compression policy and continuous aggregates for 1m/5m/1h/1d candles; retention policies configurable.
- **Data retention**: configurable per item type (e.g. news 180 days hot, quotes ticks 30 days, aggregates forever). A retention job enforces it.
- **Meilisearch index settings** defined in code (filterable/sortable/searchable attributes, ranking rules, synonyms per language), applied idempotently at startup. A `reindex` admin command rebuilds from Postgres with zero-downtime index swap.
- All migrations reversible where feasible; never edit an applied migration.

---

## 12. Observability & operations
- Structured JSON logs with `request_id`, client IP (configurable masking), `source_id`, `item_id`, span timing.
- Metrics (Prometheus): HTTP latency/status by route, WS connections/subscriptions/messages/lag/drops, LLM brief latency/failures, ingest fetch stats per source, enrichment stage latency/errors, bus consumer lag, DLQ size, DB pool stats, cache hit ratio.
- Ship `docker-compose` profiles for Prometheus + Grafana with a starter dashboard JSON in `deploy/grafana/`.
- Optional OTLP tracing export (feature flag / config).
- `docs/operations.md`: how to scale each service, backup/restore Postgres, rotate keys, add sources, replay the DLQ, and common runbooks.

---

## 13. Quality bar
- **Clean architecture**: domain in `wireroom-core`, adapters at the edges, traits for every external dependency, dependency injection via constructor arguments / `Arc<dyn Trait>`; no global mutable state.
- Workspace-wide lints: `#![forbid(unsafe_code)]` (unless an ADR justifies it), `clippy::pedantic` warnings reviewed (allow-list documented), `missing_docs` on public items of library crates.
- Config validated at startup with human-readable errors; secrets only from env/secret files, never committed. Provide `.env.example`.
- **Tests**:
  - unit tests for every stage, parser, filter compiler, and matcher;
  - property tests for filter consistency;
  - adapter tests against recorded fixtures with `wiremock` (no live network in CI);
  - integration tests with `testcontainers` (Postgres/Timescale, NATS, Meilisearch, Redis) covering ingest → enrich → store → index → WS delivery end to end;
  - WebSocket protocol tests (subscribe, catch-up boundary, backpressure, limits);
  - `criterion` benchmarks for matcher and enrichment;
  - a k6/goose load test script for REST + WS with documented results.
  - Target ≥ 80% line coverage on library crates (`cargo llvm-cov`).
- **CI** (`.github/workflows/ci.yml`): fmt, clippy (-D warnings), tests (with service containers), `cargo deny check`, `cargo audit`, build Docker image, cache with `Swatinem/rust-cache`.
- **Docker**: one multi-stage image (cargo-chef), non-root user, small runtime base, healthchecks; compose file runs the full stack locally with one command.
- **Docs**: README with a quickstart (clone → `docker compose up` → first API call → first WS subscription in under 5 minutes), `docs/api.md` with filter and WS examples in curl and JavaScript, `docs/sources.md` with step-by-step "add a feed" and "add a source type".

---

## 13a. Test dashboard (`dashboard/`)

Purpose: see and test **every** API capability visually. It is a client of the public API only — no backdoor endpoints.

**Layout** (single page, dark theme, responsive down to laptop width):
- **Top bar**: global search (`q`), time window chips (1h / 6h / 24h / 48h / 7d / custom), region presets (Global, Americas, Europe, MENA, Africa, Asia, Oceania, Latin America → set bbox + continent filter), connection indicator (WS connected / reconnecting / lag).
- **Center: world map** (MapLibre GL):
  - news items as clustered markers (cluster counts, click to expand, popup with title/source/time/category/link);
  - **layer panel** built dynamically from `/v1/layers` (toggle on/off, legend from style hints, severity-scaled symbols, polygons for alerts);
  - **country choropleth** from `/v1/countries` Signal Index (toggleable), click a country → country drawer;
  - live items animate in (brief pulse) as they arrive over WebSocket;
  - "filter to map view" toggle that sends the current viewport as `bbox`.
- **Left sidebar: filter builder** generated from `/v1/taxonomy/*`, `/v1/languages`, `/v1/sources` and `/v1/facets` — category → subcategory tree, continent/country/state pickers, bloc, language, source, tags, entities, ticker, sentiment/importance sliders, event kind/severity; **facet counts next to every option**; "show as JSON" of the current `Filter` with copy button; shareable URL state (all filters encoded in the query string).
- **Right sidebar: live feed** (virtualized list) for the current filter via WS `subscribe`, with pause/resume, new-items counter, cluster grouping ("+5 sources"), and item detail drawer (all fields incl. classification provenance + confidence — useful for debugging enrichment).
- **Bottom/Tab panels**:
  - **Briefs**: global/continent/country briefs with cited items (click → highlight on map);
  - **Trending** clusters;
  - **Markets**: watchlist of quotes (live via WS), mini sparkline charts from `/v1/quotes/{symbol}/history`, exchange open/closed states from `/v1/markets`, crypto ticker;
  - **Country drawer**: Signal Index chart with component breakdown, top clusters, events, brief;
  - **System health**: per-source status (OK / degraded / circuit-open), last fetch, items/hour, error rates, bus lag, WS connections — from `/v1/system/status` + `system` channel;
  - **API playground**: build a filter → see the exact REST URL, curl command, WS subscribe message, and the raw JSON response; send arbitrary WS messages and view the raw frame log.

**Engineering requirements**
- TypeScript strict mode; API types generated from `/openapi.json` (e.g. `openapi-typescript`) — regenerate in CI and fail on drift.
- A single WS client module with auto-reconnect (exponential backoff + jitter), resubscribe on reconnect using `since` (last item id) for gap-free catch-up, heartbeat, and backpressure-safe rendering (batch DOM updates per animation frame; cap in-memory items).
- Map performance: GPU clustering, at least 20k points smooth; use `/v1/geo/items?cluster_zoom=` for very large sets.
- Config via env (`VITE_API_URL`, `VITE_WS_URL`, `VITE_MAP_STYLE_URL`).
- Served by its own container in docker-compose (nginx serving the static build) at `http://localhost:3000`; `npm run dev` for local development with proxy to the gateway.
- Tests: component tests for the filter builder and URL state (Vitest + Testing Library) and one Playwright end-to-end test (load page → map renders → apply a filter → a live item appears).
- Keep dependencies lean; no paid map or UI services.

---

## 14. Milestones (each must meet its acceptance criteria before moving on)

**M0 — Foundation**
Workspace, toolchain, lints, CI, Dockerfile, docker-compose (Postgres+Timescale+PostGIS, NATS JetStream, Meilisearch, Redis), `wireroom-core` types, `wireroom-config`, `wireroom-telemetry`, migrations skeleton, taxonomy seed files + loader.
✅ `docker compose up` starts all infra; every service binary starts, logs JSON, exposes `/healthz` & `/metrics`; CI green.

**M1 — RSS ingestion end-to-end**
`Source` trait, registry, `rss` adapter, scheduler with adaptive polling, ETag, robots.txt, per-domain rate limit, retries, circuit breaker; enricher with normalize + exact dedupe + language detection + source-default classification; Postgres storage; publish to bus. Seed ~200 international RSS feeds across ≥30 countries and ≥10 languages in `config/sources/`.
✅ Items flow into Postgres continuously; no duplicates on restart; source health visible; integration test passes.

**M2 — Filter API**
`wireroom-filter` with SQL + Meili compilers (including `bbox` / `near` geo filters), Meilisearch indexing via outbox, REST endpoints (`/v1/items`, search, facets, taxonomy, sources, `/v1/geo/items`, `/v1/system/status`), problem+json errors, cursor pagination, OpenAPI docs, per-IP rate limits.
✅ Every filter field works and is documented with an example; property tests prove compiler consistency; `/docs` renders.

**M3 — Real-time**
WebSocket gateway with subscribe/unsubscribe, in-memory matcher with inverted index, catch-up via `since`, backpressure, limits, heartbeats; SSE endpoint; multi-replica fan-out via NATS subjects.
✅ Two gateway replicas behind a load balancer deliver correct items to 10k simulated subscribers; catch-up has no gaps/dupes; benchmark documented.

**M3b — Test dashboard v1**
Scaffold `dashboard/`: map with clustered news markers, filter builder with facets, live WS feed, item detail drawer (with classification provenance), system-health panel, API playground, URL state, generated API types, docker-compose service.
✅ From a clean `docker compose up`, opening `http://localhost:3000` shows live items on the map and feed; changing filters updates both REST results and the WS subscription; Playwright test passes. Each later milestone **must add its features to the dashboard** (layers, briefs, markets, countries) as part of its acceptance criteria.

**M4 — Global enrichment**
Gazetteer geo tagging (continent→city), blocs, entity dictionaries, keyword/regex multilingual rules for IPTC categories/subcategories, sentiment baseline, importance score, near-duplicate clustering, `google_news` and `gdelt` adapters.
✅ ≥90% of items have country + category, ≥80% of news items have a `geo` point; clusters group the same story across outlets; `/v1/trending` works; dashboard shows trending panel and accurate marker placement.

**M4b — World-event layers**
Event adapters (USGS, GDACS, NASA EONET, NASA FIRMS if key present, weather alerts, OpenSky), `EventData` + PostGIS geometry, `config/layers.yaml`, `/v1/layers*`, layer events in WS.
✅ Dashboard layer panel lists layers from the API and renders them (points + polygons, severity styling) live; adding a layer in YAML (with an existing adapter) needs no code change.

**M5 — Markets**
`QuoteProvider` trait, Yahoo provider + fallback chain, market calendar (exchanges, hours, holidays, time zones), Timescale hypertable + continuous aggregates, Binance/Coinbase WS adapters, ECB forex, coalesced real-time quote updates, `/v1/quotes*` and `/v1/markets`.
✅ Live quote updates stream over WS for configured symbols on multiple exchanges; history endpoint returns candles; provider failure falls back automatically; dashboard markets panel shows live watchlist, sparklines, and exchange states.

**M5b — Intelligence & MCP**
`wireroom-intel-worker` with briefs (Ollama + extractive fallback), Signal Index + history + component breakdown, anomaly signals, `/v1/briefs*`, `/v1/countries*`, `briefs`/`signals` WS channels, MCP endpoint with all tools from §9a.
✅ Briefs regenerate on schedule and cite real item ids; works with Ollama stopped (extractive fallback); dashboard shows briefs, choropleth, and country drawer; an MCP client can list and call every tool (integration test).

**M6 — Translation & ML (feature-flagged)**
LibreTranslate translator with caching and budgets, `translate_to` support in REST/WS; optional `ml` feature: ONNX multilingual classifier + embeddings for cross-language clustering.
✅ Builds and passes tests both with and without `--features ml`; translated titles served when requested.

**M7 — Extended sources & webhooks**
`reddit`, `searxng`, `firecrawl`, YAML-defined `html` scraper (with optional headless), `weather`; webhook subscriptions with HMAC signatures, retries, DLQ, and SSRF protection; `wireroom-admin` CLI for sources, reindex, backfill, DLQ replay; source hot reload.
✅ Adding a new RSS feed or YAML scraper requires no code change and no restart.

**M8 — Hardening & launch readiness**
Load test (document throughput, p95/p99 latencies, resource use), retention jobs, backups doc, Grafana dashboard, security review (input validation, SSRF protection for any user-supplied URLs such as webhooks/test-fetch, header limits, dependency audit), final docs pass.
✅ All quality-bar items in §13 satisfied; README quickstart verified from a clean clone.

---

## 15. Legal & ethical constraints (enforce in code and config)
- Respect `robots.txt`, rate limits, and site terms; identify the crawler honestly in `User-Agent`.
- Serve only headlines, short excerpts, metadata, and links — never full copyrighted articles.
- Market data from unofficial endpoints is for personal/internal use; make providers configurable so the operator can switch to licensed feeds. Document this clearly in README.
- Block SSRF: any URL that comes from users (webhooks, admin test-fetch) must be validated against private/link-local/metadata IP ranges.

---

## 16. First actions
1. Create `PLAN.md` as described in §0, including any questions or risks you see in this spec.
2. Implement **M0**, run all checks, and report: what was built, how to run it, check results, and what's next.
   Milestone order: M0 → M1 → M2 → M3 → M3b → M4 → M4b → M5 → M5b → M6 → M7 → M8.
3. Continue milestone by milestone, reporting at the end of each.