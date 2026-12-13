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
- [ ] **M4 — Global enrichment**
- [ ] **M4b — World-event layers**
- [ ] **M5 — Markets**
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

## 11. Deferred (with reason)

| Item | Deferred to | Reason |
|---|---|---|
| `Filter` struct in `wireroom-core` | M2 | Designed together with its compilers and property tests. |
| Hot reload inside docker compose on Windows hosts | — | Bind-mount file events do not reach Linux containers from Windows; edits apply on `docker compose restart ingest`. Native and Linux hosts reload live. |
| ISO 3166-2 subdivisions, GeoNames cities | M4 | Need the gazetteer import pipeline. |
| Firecrawl compose profile | M7 | Self-hosted Firecrawl is a multi-container stack; added with its adapter. |
| Dashboard layers, briefs, markets, countries panels | M4b–M5b | Added by the milestones that build those APIs (spec §14). |
| `layer` filter field | M4b | Shorthand for a map layer's filter; needs `config/layers.yaml`. |
| Grafana starter dashboard JSON | M8 | Metrics worth charting appear from M1 on; spec puts it in M8. |
| Coverage measurement (`cargo llvm-cov`) | M8 | Target applies to the finished library crates. |
| WebSocket `briefs` / `signals` channels | M5b | They carry briefs and Signal Index changes, built in M5b. |
| `translate_to` on WS/SSE | M6 | Needs the translator. |
| Quote coalescing per symbol per connection | M5 | Quote streams arrive in M5; the queue design leaves room for per-symbol slots. |
| `reddit` adapter | M7 | Reddit's robots.txt disallows all crawlers and its Public Content Policy requires the official Data API: build it on OAuth with an app the operator registers (free, non-commercial, ~100 req/min); no scraping. |
| Publish-sequence catch-up cursor | — | Closes the millisecond out-of-order commit window described in ADR-0011 if it ever matters. |
