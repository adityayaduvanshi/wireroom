<img src="dashboard/public/favicon.svg" alt="" width="72" />

# Wireroom

Global real-time intelligence, news and markets platform, written in Rust and API-first.

Wireroom collects news, world events and market data from free public sources worldwide, normalizes
them into one `Item` schema, enriches and geolocates them, and serves them through a REST filter
API, WebSocket/SSE push, GeoJSON map layers, AI briefs and an MCP endpoint. A test dashboard
exercises the whole API.

**Live: [wire.encra.dev](https://wire.encra.dev)**

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/dashboard-light.png" />
  <img src="docs/images/dashboard-dark.png" alt="The Wireroom dashboard: filters with counts on the left, a world map of news clusters and event layers in the middle, and the live feed on the right" />
</picture>

On a phone:

<p>
  <img src="docs/images/phone-map.png" alt="The news map on a phone, dark theme" width="32%" />
  <img src="docs/images/phone-feed.png" alt="The live feed on a phone, light theme" width="32%" />
  <img src="docs/images/phone-markets.png" alt="The markets list on a phone, dark theme" width="32%" />
</p>

> **Status: milestone M5.** 297 verified feeds (68 countries, 32 languages) plus GDELT's worldwide
> article stream are ingested and enriched: placed on the map down to the city the story is about,
> categorized (IPTC), tagged with people, organisations and tickers, scored, and grouped into
> stories across outlets. Served by the `/v1` filter API (OpenAPI docs at `/docs`), `/v1/trending`,
> live WebSocket/SSE, and the test dashboard at **http://localhost:3000**. World-event layers
> (earthquakes, storms, fires, floods, European weather warnings, flights) are served at
> `/v1/layers` and drawn live on the dashboard map. Market data (live crypto, ECB forex, US
> stocks and ETFs with a free Finnhub key) is served at `/v1/quotes`, `/v1/markets` and as live
> WebSocket updates. How long data is kept is set on the dashboard's **`/admin`** page (on the
> machine running Wireroom; presets include a 500 MB free-tier profile). Intelligence and MCP
> (M5b) come next; see
> [`PLAN.md`](PLAN.md), [`docs/enrichment.md`](docs/enrichment.md) and [`docs/api.md`](docs/api.md).

## Quickstart

Requirements: Docker with Compose v2. Rust 1.100 is only needed to build outside Docker.

```bash
git clone https://github.com/adityayaduvanshi/wireroom.git && cd wireroom
cp .env.example .env             # optional: change ports/passwords
docker compose up -d --build      # infrastructure + all services
scripts/smoke.sh                  # verify everything is healthy
# test dashboard (map, filters, live feed, health, API playground): http://localhost:3000
# data retention (this machine only):                               http://localhost:3000/admin
curl -s 'http://localhost:8080/v1/items?country=IN&from=24h&limit=5'
curl -s 'http://localhost:8080/v1/items?q=climate&lang=en'
curl -N 'http://localhost:8080/v1/stream?continent=europe'   # live items (SSE)
# interactive API docs: http://localhost:8080/docs   (import /openapi.json into Postman)
```

First WebSocket subscription (browser console or Node 22+):

```js
const ws = new WebSocket("ws://localhost:8080/v1/ws");
ws.onopen = () => ws.send(JSON.stringify({ op: "subscribe", id: "asia", filter: { continent: ["asia"] } }));
ws.onmessage = (e) => console.log(JSON.parse(e.data));
```

`http://localhost:9101/metrics` … `:9104/metrics` expose Prometheus metrics for ingest, enricher,
gateway and intel-worker.

## Development

```bash
docker compose up -d postgres nats meilisearch redis   # infrastructure only
cargo run -p wireroom-admin -- bootstrap                   # migrations + taxonomy (WIREROOM_ENV=development)
cargo run -p wireroom-gateway                              # API on 127.0.0.1:8080
WIREROOM__TELEMETRY__LOG_FORMAT=pretty cargo run -p wireroom-ingest
```

Dashboard (Node 22+; the dev server proxies `/v1` to the gateway port from `.env`):

```bash
cd dashboard && npm ci
npm run dev                 # http://localhost:5173
npm run check               # typecheck, lint, unit/component tests, build
npx playwright install chromium && npm run e2e   # against http://localhost:3000 (DASHBOARD_URL to override)
# after an API change: cargo run -p wireroom-gateway -- openapi > dashboard/openapi.json && npm run gen:api
```

Search engines and link previews use the site address `https://wire.encra.dev`; for your own
domain, build with `--build-arg VITE_SITE_URL=https://example.org`.

Checks run in CI and before every milestone is closed:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features     # needs Docker (testcontainers)
cargo deny check && cargo audit
scripts/smoke.sh
```

After changing a SQL query, refresh the offline query data with
`DATABASE_URL=postgres://wireroom:wireroom@localhost:55432/wireroom cargo sqlx prepare --workspace`.

## Layout

| Path | Contents |
|---|---|
| `crates/` | Libraries: `wireroom-core`, `wireroom-config`, `wireroom-telemetry`, `wireroom-bus`, `wireroom-storage`, `wireroom-sources`, `wireroom-enrich`, `wireroom-geo`, `wireroom-filter`, `wireroom-search`, `wireroom-testkit` (+ test-only `wireroom-e2e`) |
| `services/` | Binaries: `wireroom-ingest`, `wireroom-enricher`, `wireroom-gateway`, `wireroom-intel-worker`, `wireroom-admin` |
| `dashboard/` | Test dashboard (Vite, React, shadcn/ui, MapLibre); see ADR-0012 |
| `config/` | YAML configuration, taxonomies and gazetteer, enrichment rules (`rules/`) |
| `migrations/` | Reversible SQL migrations |
| `docs/` | API guide (`api.md`), sources guide, architecture, operations, ADRs |
| `scripts/` | Smoke test, taxonomy seeding |

## Data sources and licences

Taxonomy and gazetteer data: UN M49, GeoNames (CC BY 4.0), Google canonical country centroids
(CC BY 4.0), IPTC Media Topics (CC BY 4.0, © IPTC), Unicode CLDR (Unicode License v3). GDELT data
(https://www.gdeltproject.org) is free and open. See [ADR-0002](docs/adr/0002-taxonomy-seeding.md).

World-event layers: USGS earthquakes (public domain), GDACS (EC JRC), NASA EONET and NASA FIRMS
(NASA open data; FIRMS needs a free MAP_KEY), MeteoAlarm warnings (CC BY 4.0, MeteoAlarm.org), and
aircraft positions from The OpenSky Network (anonymous access, non-commercial research use). Each
layer names its sources in `/v1/layers` (`attribution`).

Market data: Binance and Coinbase public market-data feeds, ECB euro reference rates, Finnhub and
Alpha Vantage (free keys the operator registers). Quotes are for personal / internal use and are
not investment advice; providers are pluggable so an operator can switch to licensed feeds.

Wireroom stores and serves only headlines, short excerpts, metadata and links, never full articles.
It identifies itself honestly and respects `robots.txt` and rate limits.

## Licence

Apache-2.0.
