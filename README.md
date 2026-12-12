# Wireroom

Global real-time intelligence, news and markets platform, written in Rust and API-first.

Wireroom collects news, world events and market data from free public sources worldwide, normalizes
them into one `Item` schema, enriches and geolocates them, and serves them through a REST filter
API, WebSocket/SSE push, GeoJSON map layers, AI briefs and an MCP endpoint. A test dashboard
exercises the whole API.

> **Status: milestone M3.** 292 verified feeds (68 countries, 32 languages) are ingested, enriched,
> stored and indexed continuously, served by the `/v1` filter API (OpenAPI docs at `/docs`) and
> pushed live over WebSocket (`/v1/ws`) and SSE (`/v1/stream`) with gap-free catch-up. The test
> dashboard comes next; see [`PLAN.md`](PLAN.md).

## Quickstart

Requirements: Docker with Compose v2. Rust 1.100 is only needed to build outside Docker.

```bash
git clone https://github.com/adityayaduvanshi/wireroom.git && cd wireroom
cp .env.example .env             # optional: change ports/passwords
docker compose up -d --build      # infrastructure + all services
scripts/smoke.sh                  # verify everything is healthy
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
| `crates/` | Libraries: `wireroom-core`, `wireroom-config`, `wireroom-telemetry`, `wireroom-bus`, `wireroom-storage`, `wireroom-sources`, `wireroom-enrich`, `wireroom-filter`, `wireroom-search`, `wireroom-testkit` (+ test-only `wireroom-e2e`) |
| `services/` | Binaries: `wireroom-ingest`, `wireroom-enricher`, `wireroom-gateway`, `wireroom-intel-worker`, `wireroom-admin` |
| `config/` | YAML configuration and taxonomies |
| `migrations/` | Reversible SQL migrations |
| `docs/` | API guide (`api.md`), sources guide, architecture, operations, ADRs |
| `scripts/` | Smoke test, taxonomy seeding |

## Data sources and licences

Taxonomy data: UN M49, GeoNames (CC BY 4.0), Google canonical country centroids (CC BY 4.0),
IPTC Media Topics (CC BY 4.0, © IPTC). See [ADR-0002](docs/adr/0002-taxonomy-seeding.md).

Wireroom stores and serves only headlines, short excerpts, metadata and links, never full articles.
Market data from unofficial endpoints (added in M5) is for personal/internal use; operators should
switch to licensed feeds for anything else. Wireroom identifies itself honestly and respects
`robots.txt` and rate limits.

## Licence

Apache-2.0.
