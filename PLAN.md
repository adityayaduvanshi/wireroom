# Wireroom — Implementation Plan

Living document. Updated at the end of every milestone (§0 of `CLAUDE.md`).

## 1. Understanding of the system

Wireroom is an **API-first** platform that continuously collects news, world events and market data from
free/public sources worldwide, normalizes everything into one `Item` schema, enriches it (language,
geo, entities, category, sentiment, importance, clusters), stores it (Postgres + TimescaleDB +
PostGIS as truth, Meilisearch for filtering/search) and serves it through:

- a REST filter API (`/v1/*`) with one filter grammar,
- real-time push (WebSocket `/v1/ws`, SSE `/v1/stream`) using the *same* filter grammar,
- GeoJSON map layers, AI briefs (local Ollama, extractive fallback), a per-country Signal Index,
- an MCP endpoint (`/mcp`) for AI agents,
- a test dashboard (Vite + React + MapLibre) that exercises the public API only.

No authentication in this version; per-IP limits (Redis-backed) protect it. All services are
stateless and talk through NATS JetStream; every external dependency sits behind a trait.

Data flow: `sources → wireroom-ingest → NATS RAW → wireroom-enricher (N replicas) → Postgres + outbox →
Meilisearch + NATS ITEMS → wireroom-gateway (N replicas) → clients`.

## 2. Workspace layout

The repository root **is** the `wireroom/` workspace from §3 of the spec.

```
Cargo.toml  rust-toolchain.toml  deny.toml  Dockerfile  docker-compose.yml  .env.example
config/{default,development,production}.yaml
config/taxonomy/{iptc_media_topics,regions_m49,countries,languages,blocs}.yaml
config/sources/  config/rules/        (populated from M1 / M4)
migrations/                           (sqlx, reversible up/down pairs)
crates/wireroom-*                        (libraries)
services/wireroom-*                      (binaries)
scripts/  docs/  deploy/  dashboard/  .github/workflows/
```

Crates are created **when their milestone starts** — no empty placeholder crates (rule §0.4).

## 3. Crates and why

| Crate | Milestone | Purpose / reason |
|---|---|---|
| `wireroom-core` | M0 | Domain types (`Item`, newtype codes, `Region`, `EventData`, `MarketData`, taxonomy model). No I/O, so it is trivially testable and every other crate can depend on it. |
| `wireroom-config` | M0 | Typed config via `figment` (YAML + `WIREROOM__*` env overrides) with startup validation; taxonomy YAML loader + cross-reference validation. |
| `wireroom-telemetry` | M0 | Shared tracing (JSON logs), Prometheus recorder, ops HTTP server (`/healthz`, `/readyz`, `/metrics`), readiness-check trait, shutdown signal. Keeps every binary identical in operational behaviour. |
| `wireroom-storage` | M0 | Postgres pool, embedded migrations, taxonomy sync, Postgres readiness check. Grows repositories in M1+. |
| `wireroom-testkit` | M0 | Testcontainers helpers (Postgres/Timescale/PostGIS now; NATS/Meili/Redis later), fixtures. |
| `wireroom-bus` | M1 | NATS JetStream streams (RAW/ITEMS/DLQ), subjects, msg-id dedupe, pull consumer, dead letters, NATS readiness. |
| `wireroom-sources` | M1 | `Source` trait, YAML definitions + registry, shared `FetchContext` (robots.txt, per-domain Redis/memory rate limits, concurrency caps, conditional GET, retries), polling policy, `rss` adapter. |
| `wireroom-enrich` | M1 | Composable `Stage` pipeline: normalize, dedupe keys, language (lingua + whatlang), source defaults. |
| `wireroom-e2e` | M1 | Test-only crate: end-to-end tests across ingest, bus, enricher and storage. |
| `wireroom-filter` | M2 | `Filter` wire format (query/JSON), strict validation against the taxonomy, and three compilers with identical semantics: in-memory matcher, parameterized SQL, escaped Meilisearch expression (ADR-0010). |
| `wireroom-search` | M2 | `SearchIndex` trait + Meilisearch implementation over its REST API (no SDK; ADR-0010). |
| `wireroom-geo` | M4 | Gazetteer, geocoding, GeoJSON builders. |
| `wireroom-intel` | M5b | Briefs, trending, Signal Index, anomalies. |
| `wireroom-mcp` | M5b | MCP Streamable-HTTP server. |

Binaries: `wireroom-ingest`, `wireroom-enricher`, `wireroom-gateway`, `wireroom-intel-worker`, `wireroom-admin` (CLI).

Key third-party crates (versions checked against crates.io on 2026-12-12): tokio 1.54, axum 0.8,
tower 0.5, tower-http 0.7, serde 1, serde_json 1, serde-saphyr 3 (YAML, see ADR-0001), figment 0.10,
thiserror 2, anyhow 1, tracing 0.1, tracing-subscriber 0.3, metrics 0.25,
metrics-exporter-prometheus 0.19, ulid 3, time 0.3, url 2, sqlx 0.9, clap 4, insta 1, proptest 1,
testcontainers 0.29 (generic images; `testcontainers-modules` 0.15 conflicts with 0.29).

## 4. Milestones

- [x] **M0 — Foundation** (completed 2026-12-13; see report below)
  - [x] Workspace, toolchain pin, workspace lints (`forbid(unsafe_code)`, pedantic reviewed, `missing_docs`)
  - [x] `wireroom-core` domain types with validated newtypes + `insta` snapshot of `Item` JSON + `proptest`
  - [x] `wireroom-config` (figment + YAML provider + env overrides + validation) and taxonomy loader
  - [x] `wireroom-telemetry` (JSON logs, Prometheus, ops server, readiness, shutdown)
  - [x] `wireroom-storage` (pool, migrations skeleton, taxonomy sync, readiness) + `wireroom-testkit`
  - [x] Service binaries start, log JSON, expose `/healthz`, `/readyz`, `/metrics`
  - [x] `wireroom-admin` CLI: `config check`, `migrate`, `taxonomy validate|sync`
  - [x] Taxonomy seed files generated by `scripts/seed_taxonomy.sh` from UN M49, GeoNames, IPTC, Google canonical centroids; blocs hand-maintained
  - [x] Dockerfile (cargo-chef, non-root), docker-compose (Postgres+Timescale+PostGIS, NATS JetStream, Meilisearch, Redis; profiles for Ollama, LibreTranslate, Prometheus+Grafana)
  - [x] CI workflow (fmt, clippy, tests, deny, audit, docker build), `deny.toml`
  - [x] `scripts/smoke.sh`, README quickstart (M0 level), ADRs
  - [x] Checks: fmt, clippy `-D warnings`, tests, compose up + smoke
- [x] **M1 — RSS ingestion end-to-end** (completed 2026-12-13; see report below)
  - [x] `Source` trait, YAML definitions, registry (unknown types fail validation), `rss` adapter (RSS/Atom/JSON Feed)
  - [x] Scheduler: Postgres leases (`SKIP LOCKED`), adaptive polling, ETag/Last-Modified, seen-id tracking
  - [x] robots.txt (RFC 9309), per-domain rate limit (Redis or memory) + concurrency cap, retries with backoff/jitter/Retry-After, circuit breaker
  - [x] Source hot reload (debounced file watcher; broken edits keep the previous registry)
  - [x] NATS JetStream RAW/ITEMS/DLQ with `Nats-Msg-Id` dedupe; enricher durable consumer with retries and dead-lettering
  - [x] Enricher stages: normalize, exact dedupe keys, language detection, source-default classification
  - [x] Postgres: sources/source_state (health), items hypertable, item_keys, transactional outbox + relay to ITEMS
  - [x] 293 verified feeds, 68 countries, 32 languages; `wireroom-admin sources validate|list|check`
  - [x] Integration tests (bus, storage, e2e incl. restart without duplicates and hot reload); smoke test extended
- [x] **M2 — Filter API** (completed 2026-12-13; see report below)
  - [x] `wireroom-filter`: one grammar for query params and JSON; strict validation (unknown fields/codes, limits) with per-field errors
  - [x] Compilers: in-memory matcher, parameterized SQL (incl. `bbox`/`near` via PostGIS), escaped Meilisearch filter
  - [x] Property test: matcher = SQL = Meilisearch on random items × filters
  - [x] Search indexing via the outbox (`indexed_at`), `wireroom-admin search reindex` (atomic swap), auto-index on bootstrap
  - [x] REST: `/v1/items`, `POST /v1/items/search`, `/v1/items/{id}`, `/v1/facets`, `/v1/geo/items` (+ clustering), `/v1/taxonomy/*`, `/v1/languages`, `/v1/sources`, `/v1/system/status`
  - [x] problem+json (RFC 9457), signed cursors (keyset for Postgres, offset for search), ETags, per-IP rate limits (Redis) with `RateLimit-*`
  - [x] OpenAPI 3.1 at `/openapi.json`, Scalar docs at `/docs`; `docs/api.md` documents every filter field with an example
- [x] **M3 — Real-time** (completed 2026-12-13; see report below)
  - [x] `SubscriptionIndex` (inverted index) + property test against a full scan + criterion benchmark with 100k subscriptions
  - [x] Gateway hub: NATS subjects planned from the union of local filters, `Nats-Msg-Id` dedupe, bounded per-connection queues with `drop_oldest` / `disconnect`
  - [x] WebSocket `/v1/ws` protocol v1 (subscribe / unsubscribe / list / ping, `system` channel), limits per IP and connection, heartbeats, idle timeout, `reconnect` on shutdown
  - [x] Catch-up via `since` with no gaps or duplicates at the boundary; SSE `/v1/stream` with `Last-Event-ID`
  - [x] Two-replica test with 10,000 WebSocket subscribers (200 in CI); `docs/api.md` protocol guide; ADR-0011
- [x] **M3b — Test dashboard v1** (completed 2026-12-13; see report below)
  - [x] `dashboard/`: Vite + React + TS (strict) + shadcn/ui (ADR-0012); typed client from `/openapi.json`, CI drift check
  - [x] Map (MapLibre + OpenFreeMap, GPU clustering, popups, live pulse, region presets, filter-to-map-view)
  - [x] Filter builder from the taxonomy endpoints with disjunctive facet counts; "show as JSON"; filter in the URL
  - [x] Live feed (REST page + WS subscription, virtualized, pause/resume, cluster grouping); item drawer with provenance
  - [x] System health (status, sources, `system` channel) and API playground (REST/curl/WS/SSE, raw frame console)
  - [x] Vitest component/unit tests, Playwright end-to-end test; nginx container at :3000 in docker compose
  - [x] Pulled forward from M4: country-centroid map placement (enricher stage + `wireroom-admin items backfill-geo`)
- [x] **M4 — Global enrichment** (completed 2026-12-13 with one target missed; see report below)
  - [x] Gazetteer (`wireroom-geo`): GeoNames cities, CLDR country/subdivision names, aliases, stopwords; placement rules (ADR-0013)
  - [x] Category rules (IPTC, multilingual), entity dictionaries with tickers, sentiment lexicon, importance formula
  - [x] Story clusters (key terms, Jaccard, `clusters`/`item_terms`), `/v1/trending`, `/v1/clusters/{id}`, dashboard Trending tab
  - [x] `gdelt` adapter (GKG, English + 65-language feed); no `google_news` (robots.txt, ADR-0014)
  - [x] `wireroom-admin items reenrich`; bootstrap re-enriches recent items when enrichment data changes
  - [x] Coverage measured on all stored items (report); checks; commit
  - [ ] Category coverage target (≥ 90%) not met by rules alone: 61% — see report
- [x] **M4b — World-event layers** (completed 2026-12-13; see report below)
  - [x] Event adapters: `usgs_earthquakes`, `gdacs`, `nasa_eonet`, `nasa_firms` (skipped without a MAP_KEY), `weather_alerts` (MeteoAlarm), `opensky`
  - [x] Events as items: source coordinates, reverse-geocoded region, severity-ranked importance, revisions update in place (ADR-0015)
  - [x] Migration 0007: event columns + PostGIS `footprint`; `config/layers.yaml`; `/v1/layers`, `/v1/layers/{id}` (GeoJSON, bbox on footprints, `active_only`)
  - [x] `layer` filter field in REST/WS/SSE (OR across layers), covered by the compiler property test
  - [x] robots.txt `Crawl-delay` / `Request-rate` / `Visit-time` honoured; polls outside the visit window are postponed
  - [x] Dashboard layer panel from `/v1/layers` (legend, counts, URL state), points/tracks/areas styled by severity, live layer updates over WebSocket
- [x] **M5 — Markets** (completed 2026-12-15; see report below)
  - [x] `QuoteProvider` chain: Finnhub (free key) → Alpha Vantage (free key, daily budget); no Yahoo/Stooq (robots.txt, ADR-0016, agreed with the owner)
  - [x] Crypto streams `binance_ws`, `coinbase_ws` (reconnect with backoff, idle timeout, per-symbol throttle) under an ingest stream supervisor with leases
  - [x] `forex_ecb` (ECB reference rates crossed into pairs, Frankfurter fallback)
  - [x] Market calendar `config/markets.yaml` (sessions, holidays, early closes, 24/7, FX week) with `jiff`; polling paced by market hours
  - [x] Quote fast path: batched writes to the `quotes` hypertable (compression, retention), 1m/5m/1h/1d continuous aggregates, `quote_latest`
  - [x] `/v1/quotes`, `/v1/quotes/{symbol}/history`, `/v1/markets`; live `update` frames over WS/SSE, coalesced per symbol per connection
  - [x] Dashboard Markets tab: exchange states, live watchlist, sparklines
- [x] **Data retention + admin page** (owner request, between M5 and M5b; see report below)
  - [x] Retention per data type (news, flights, events, quote ticks, candles, dedupe keys, outbox, daily stats) with bounds and presets (ADR-0017)
  - [x] Migration 0009: settings, change log, run history, search-deletion queue, daily counters, orphaned dedupe keys; Timescale tick policy replaced
  - [x] Retention job in `wireroom-intel-worker` (batched, advisory lock, storage-pressure halving); deleted articles are not re-imported (`Expired`)
  - [x] Loopback-only admin API (host check, CORS allow-list, JSON-only writes) and dashboard `/admin` page; public read-only `/v1/system/storage` + Storage tab
- [x] **Live keyword search, responsive layout, light/dark themes** (owner request, 2027-01-01):
  `q` now applies to WebSocket/SSE subscriptions (word-start match; the dashboard used to drop it, so
  unrelated live items joined search results) and the dashboard searches while typing; the
  dashboard fits phone, tablet and desktop, with a theme switch (ADR-0012).
- [ ] **M5b — Intelligence & MCP**
- [ ] **M6 — Translation & ML (feature-flagged)**
- [ ] **M7 — Extended sources & webhooks**
- [ ] **M8 — Hardening & launch readiness**

## 5. Questions and risks

1. **Scope.** The spec is many person-months of work. I will keep each milestone honest and report at
   every boundary; large data tasks (≈200 feeds in M1, gazetteer in M4) may need a review round.
2. **Windows dev host.** Development happens on Windows; `scripts/*.sh` run under Git Bash; containers
   are Linux. CI runs on Ubuntu.
3. **`serde_yaml` is deprecated.** Using `serde-saphyr` and a tiny figment provider instead (ADR-0001).
4. **Unofficial market endpoints** (Yahoo) are fragile and their terms restrict use; the spec's
   `QuoteProvider` fallback chain is the mitigation; README will state "personal/internal use".
5. **OpenSky anonymous limits** are tight; poll conservatively (M4b).
6. **ISO 3166-2 subdivisions and GeoNames cities** need a real gazetteer import; they arrive with M4
   (see Deferred). M0 ships continents, subregions, countries, languages, categories and blocs.
7. **Redis licence.** Redis 8 is tri-licensed (RSALv2/SSPLv1/AGPLv3); running the unmodified server is
   fine for this project. Valkey (BSD) is a drop-in alternative if the operator prefers it.
8. **Compile-time checked SQL** needs `.sqlx/` offline data committed (`cargo sqlx prepare`); CI sets
   `SQLX_OFFLINE=true`.

## 6. M0 report

- Checks (local, Windows 11 + Docker Desktop): `cargo fmt --check` OK, `cargo clippy -D warnings`
  (pedantic) OK, `cargo test --workspace --all-features` 49 tests OK (incl. Postgres testcontainer),
  `cargo deny check` OK, `cargo audit` OK with one *unmaintained* warning (`chrono`,
  RUSTSEC-2026-0543, transitive, no fix available), `scripts/smoke.sh` 23/23 from a clean
  `docker compose down -v`.
- CI workflow is written but has **not run on GitHub** yet (no remote configured).
- Runtime image: distroless `cc-debian13:nonroot`, ~30 MB, SIGTERM → clean exit 0.

## 7. M1 report

- Checks (local): `cargo fmt --check` OK, `cargo clippy -D warnings` (pedantic) OK, all workspace tests
  OK (unit, wiremock adapter tests, NATS/Postgres testcontainer tests, 2 end-to-end tests),
  `cargo deny check` OK, `cargo audit` OK (one transitive *unmaintained* warning: `chrono`),
  `scripts/smoke.sh` 27/27 against live feeds.
- Live run (Docker, 292 feeds): 14,033 items after ~1 h including a mid-run restart of ingest and
  enricher; **0 duplicate URLs**, 0 dead letters, outbox fully relayed (RAW = ITEMS = 14,206
  messages), 292/293 sources healthy (1 returned HTTP 4xx), 35 languages and 68 countries seen,
  98% of items carry a country (source default), ingest ~49 MiB / enricher ~39 MiB RSS.
- Language quality: detection overrode the expected language mostly for genuine cases (Japanese
  edition stories in a Korean feed, Tagalog stories in an English Philippine feed); short English
  headlines with foreign names were sometimes read as Tagalog. Fixed with an expected-language
  prior plus name-stripped re-scoring (ADR-0009). One feed (14ymedio) was dropped for spam.
- Image: 127 MB (lingua language models account for most of the growth).

## 8. M2 report

- Checks: fmt, clippy (pedantic, `-D warnings`), all workspace tests, `cargo deny check` OK;
  `scripts/smoke.sh` 36/36 (14,702 items, 14,702 search documents, 292 sources healthy, DLQ empty).
- Property test: 300 random items × 160 random filters per run; matcher, Postgres and Meilisearch
  return identical id sets (it caught two real bugs: swapped Meilisearch bbox corners and `f32`
  scores widened to `f64` on the way into the index).
- Known gap: only topic feeds set a category, so ~84% of items have none until the M4 classifier.

## 9. M3 report

- Checks: fmt, clippy (pedantic, `-D warnings`), all workspace tests, `cargo deny check` OK;
  smoke test extended with WebSocket handshake and SSE checks.
- Acceptance run (`WIREROOM_RT_CLIENTS=10000`, release build, one Windows laptop, Postgres + NATS in
  Docker): 10,000 WebSocket clients split over **two gateway replicas** with 7 different filters,
  connected and subscribed in 10.4 s; 40 items published through the real path (Postgres outbox →
  relay → NATS) produced **161,428 deliveries, every client receiving exactly the items the
  reference matcher selects, no duplicates, nothing extra**.
- Catch-up test publishes continuously while a client replays from `since`: no gaps, no duplicates,
  history in id order. It found a real boundary bug during development (items committed before
  the history query but published by the relay after the switch to live were sent twice).
- Benchmark (criterion, 100k subscriptions, one item): inverted index 2.3 ms vs full scan 13.5 ms.
- Not covered: a separate load-balancer process (replicas are addressed directly; they share
  nothing, so a balancer adds no behaviour) and NATS outages mid-stream (clients recover with
  `since`); load test with k6/goose is M8.

## 10. M3b report

- Checks: Rust fmt/clippy/tests and `cargo deny` OK; dashboard `npm run check` (strict TypeScript,
  ESLint with the React compiler rules, Prettier, 13 Vitest tests, production build) OK; Playwright
  end-to-end test passes against both the Vite dev server and the nginx container at :3000;
  `scripts/smoke.sh` passes including 4 new dashboard checks (page, `/v1` proxy, map positions,
  WebSocket upgrade through nginx).
- Verified by hand in a browser at 1440×900: Europe preset + Sport → URL
  `?category=sport&continent=europe`, ≈335 matches, 335 map points, an all-sport feed, facet counts
  (disjunctive on the selected fields), item drawer with provenance, playground frame console
  (`list` shows the `feed` subscription and the `system` channel).
- Map placement pulled forward from M4: 15,346 stored items placed at a jittered country centroid
  by `wireroom-admin items backfill-geo` (run by `bootstrap`); new items get it in the enricher.
- Found and fixed on the way: CI only ran on pushes to `main` while the branch is `master` (no
  M0–M3 run had happened); the OpenAPI document now includes `/v1/ws` and `/v1/stream`.
- The Playwright live-item step injects one marked frame through a proxied WebSocket (ADR-0012);
  the subscription and the server's replies in that test are real.
- Bloomberg: 5 official section feeds added (markets, economics, politics, technology, industries);
  297 sources in total. Reddit stays in M7 on the official Data API.

## 11. M4 report

- Checks: fmt, clippy (`-D warnings`), all workspace tests (incl. new gazetteer, rules, clustering
  and trending tests), `cargo deny` OK; dashboard check and Playwright pass; `scripts/smoke.sh`
  passes with 5 new M4 checks.
- Re-enrichment of all 17,948 stored items (3.6 min, release build):

  | Metric | Before M4 | After | Target |
  |---|---|---|---|
  | Country | 98% | 99.2% | ≥ 90% (with category) |
  | Map position | source centroid only | 99.2% (city 3,328 · state 634 · country 13,837) | ≥ 80% of news |
  | Category | 16% | **61.1%** | ≥ 90% — **missed** |
  | In a multi-outlet story | – | 7.7% (814 stories) | stories grouped |

- Gazetteer precision: on 400 random headlines ~95% of placements correct by manual review;
  errors are mostly person or team names (added to `stopwords.yaml`). A name that is also a country
  means the country.
- Category rules: tuned on a 3,000-headline sample from 38.7% → 57.6% rule-only coverage with
  manual precision review; false friends removed ("final", "brand", "morto", Vietnamese "nổ").
  The remaining items are long-tail (features, opinion, local news, generic titles) and languages
  with few terms (ko, ar, vi, sv, zh, hi ~25–40%). Reaching 90% needs the classifier of M6 (ONNX
  model, or an LLM through the provider-agnostic interface) for items the rules leave empty; the
  rules stay as the fast, explainable first pass.
- Clusters: the first run showed chaining (unrelated stories joined through one loose member) and
  feed boilerplate; fixed with title-weighted key terms, same-language matching and a check
  against the story's lead item. Sampled multi-source clusters are correct.
- GDELT: both feeds live (150 items/15 min each); the translation feed often lists files before
  uploading them, handled by falling back to earlier slots. Google News not used (ADR-0014).
- Found on the way: the dashboard's nginx resolved the gateway once at startup and returned 502
  after the gateway container was recreated; it now resolves per request.

## 12. M4b report

- Checks: fmt, clippy (`-D warnings`), all workspace tests (new adapter, robots, layer filter,
  event enrichment and `/v1/layers` tests; the compiler property test now covers `layer` and
  `exclude_event_kind`), `cargo deny` OK; dashboard typecheck, lint, Vitest (14) and Playwright (2,
  incl. the layer panel) pass; `scripts/smoke.sh` passes with 4 new M4b checks.
- Live after the first polls: 62 earthquakes (USGS), 29 EONET events (2 cyclones with tracks,
  volcanoes, wildfires), 429 MeteoAlarm warnings in 33 countries (placed at city 108 · state 63 ·
  country 258), 1,484 aircraft incl. a 7700 emergency squawk. On OpenSky's second poll 1,016
  aircraft were updated in place and 464 added: revisions update the same item.
- GDACS: its robots.txt allows 04:00-06:45 UTC only; the first poll was postponed ~20 h to that
  window, as designed (ADR-0015). NASA FIRMS is skipped until `WIREROOM_FIRMS_MAP_KEY` is set.
- US weather warnings: api.weather.gov disallows all agents in robots.txt, so not used.
- Found on the way: ~1,500 aircraft flooded the live feed and a third of the news map's point
  budget. Added `exclude_event_kind`; the dashboard keeps flights to their layer unless the filter
  asks for events. Several MeteoAlarm warnings legitimately share an area link, so the smoke
  test's duplicate-URL check now covers non-event items.
- Docker Desktop failed to start again on the stale `dockerInference` socket; removing the two
  empty socket files fixed it (same as before; `.claude/fix-docker.ps1` locally).

## 13. M5 report

- Decision with the owner: Yahoo Finance, Stooq, Twelve Data and CoinGecko's API disallow
  automated agents in robots.txt, so stock quotes use Finnhub (free key) with Alpha Vantage as
  fallback; crypto and forex need no key (ADR-0016).
- Checks: fmt, clippy (`-D warnings`), all workspace tests (calendar incl. DST and early closes,
  providers against recorded responses, provider fallback, Binance/Coinbase/ECB parsing, quote
  matcher, per-symbol coalescing, hub quote delivery, quotes/history/markets end to end through
  Postgres and the continuous aggregates), `cargo deny` OK; dashboard typecheck, lint, Vitest (14),
  Playwright (3, incl. the Markets tab); `scripts/smoke.sh` passes with 4 new M5 checks.
- Live: Binance and Coinbase streams connected within a second of startup (10 crypto symbols,
  ~2 quotes/s after throttling); 15 ECB pairs; 1-minute BTCUSDT candles from the aggregates; the
  dashboard watchlist updated 6 of 10 prices within 8 s. Market states matched the clock (NYSE
  after hours, Tokyo and Sydney open, Hong Kong closed at 00:12 UTC on a Tuesday).
- Not verified live: Finnhub/Alpha Vantage (no keys in this environment; covered by recorded-
  response tests) and the stream supervisor's hand-over between two replicas (one replica ran).
- Found on the way: the category-coverage smoke check counted aircraft and other events and had
  dropped to its threshold; it now measures news items (56%). Port 3000 was taken by another
  local dev server, so the dashboard was checked on 3001 (`WIREROOM_DASHBOARD_PORT`).

## 14. Data retention report

- Asked for by the owner, who plans a 500 MB hosted free database plan (Supabase). Built on branch
  `feat/retention-admin` before M5b, because M5b's Signal Index baselines need the daily counters
  it starts collecting.
- Defaults (YAML): news 30 days (was unlimited), flights 1 hour, ended events 30 days, ticks
  30 days, candles and daily counters forever. The *Free tier (500 MB)* preset keeps 2 days of
  news. Settings changed on the page are stored in the database and logged.
- Not done here: running on a hosted Postgres without TimescaleDB (Supabase); items stay a
  hypertable and ticks/candles use `drop_chunks`. A free-tier profile (native partitions, no
  continuous aggregates) is a separate step.
- Incident: while checking that migration 0009 reverts, `sqlx migrate revert` ran before 0009 was
  applied and reverted 0008, dropping the local quote history (about 3 days of ticks and candles).
  Quotes resumed immediately; no other data was affected. Revert only right after a successful
  `migrate run` of the migration under test.

## 15. Deferred (with reason)

| Item | Deferred to | Reason |
|---|---|---|
| `Filter` struct in `wireroom-core` | M2 | Designed together with its compilers and property tests. |
| Hot reload inside docker compose on Windows hosts | — | Bind-mount file events do not reach Linux containers from Windows; edits apply on `docker compose restart ingest`. Native and Linux hosts reload live. |
| Firecrawl compose profile | M7 | Self-hosted Firecrawl is a multi-container stack; added with its adapter. |
| Dashboard layers, briefs, markets, countries panels | M4b–M5b | Added by the milestones that build those APIs (spec §14). |
| US severe-weather warnings | — | api.weather.gov's robots.txt disallows all agents; Europe is covered by MeteoAlarm. Revisit if NWS publishes a permitted feed. |
| Non-US stock quotes | — | Finnhub's free plan covers US listings only; add a licensed or free provider for other exchanges as another `QuoteProvider`. |
| Holidays for JPX, HKEX, SSE, NSE, ASX, Euronext | M8 | Only NYSE, Nasdaq, LSE and Xetra holidays are configured (2026-2027); others report `holidays_configured: false`. |
| Polygons for MeteoAlarm warnings | — | The Atom feeds carry EMMA area codes only; warnings are placed by area name. |
| Grafana starter dashboard JSON | M8 | Metrics worth charting appear from M1 on; spec puts it in M8. |
| Coverage measurement (`cargo llvm-cov`) | M8 | Target applies to the finished library crates. |
| WebSocket `briefs` / `signals` channels | M5b | They carry briefs and Signal Index changes, built in M5b. |
| `translate_to` on WS/SSE | M6 | Needs the translator. |
| `google_news` adapter | — | news.google.com robots.txt disallows `/rss`; replaced by GDELT + direct feeds (ADR-0014, agreed with the owner). |
| Cross-language story clusters | M6 | Needs multilingual embeddings (`ml` feature). |
| `reddit` adapter | M7 | Reddit's robots.txt disallows all crawlers and its Public Content Policy requires the official Data API: build it on OAuth with an app the operator registers (free, non-commercial, ~100 req/min); no scraping. |
| Publish-sequence catch-up cursor | — | Closes the millisecond out-of-order commit window described in ADR-0011 if it ever matters. |
