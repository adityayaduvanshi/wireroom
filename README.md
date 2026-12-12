# Pulse

Global real-time intelligence, news and markets platform, written in Rust and API-first.

Pulse collects news, world events and market data from free public sources worldwide, normalizes
them into one `Item` schema, enriches and geolocates them, and serves them through a REST filter
API, WebSocket/SSE push, GeoJSON map layers, AI briefs and an MCP endpoint. A test dashboard
exercises the whole API.

> **Status: milestone M0 (foundation).** The workspace, domain model, configuration, taxonomy,
> storage, observability and container stack are in place. Every service starts, logs JSON and
> exposes health and metrics endpoints. Ingestion, the `/v1` API, real-time delivery and the
> dashboard arrive in later milestones; see [`PLAN.md`](PLAN.md).

## Quickstart

Requirements: Docker with Compose v2. Rust 1.100 is only needed to build outside Docker.

```bash
git clone <this repository> pulse && cd pulse
cp .env.example .env             # optional: change ports/passwords
docker compose up -d --build      # infrastructure + all services
scripts/smoke.sh                  # verify everything is healthy
curl -i http://localhost:8080/healthz
curl -s http://localhost:8080/readyz
```

`http://localhost:9101/metrics` … `:9104/metrics` expose Prometheus metrics for ingest, enricher,
gateway and intel-worker.

## Development

```bash
docker compose up -d postgres nats meilisearch redis   # infrastructure only
cargo run -p pulse-admin -- bootstrap                   # migrations + taxonomy (PULSE_ENV=development)
cargo run -p pulse-gateway                              # API on 127.0.0.1:8080
PULSE__TELEMETRY__LOG_FORMAT=pretty cargo run -p pulse-ingest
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
`DATABASE_URL=postgres://pulse:pulse@localhost:55432/pulse cargo sqlx prepare --workspace`.

## Layout

| Path | Contents |
|---|---|
| `crates/` | Libraries: `pulse-core`, `pulse-config`, `pulse-telemetry`, `pulse-storage`, `pulse-testkit` |
| `services/` | Binaries: `pulse-ingest`, `pulse-enricher`, `pulse-gateway`, `pulse-intel-worker`, `pulse-admin` |
| `config/` | YAML configuration and taxonomies |
| `migrations/` | Reversible SQL migrations |
| `docs/` | Architecture, operations, ADRs |
| `scripts/` | Smoke test, taxonomy seeding |

## Data sources and licences

Taxonomy data: UN M49, GeoNames (CC BY 4.0), Google canonical country centroids (CC BY 4.0),
IPTC Media Topics (CC BY 4.0, © IPTC). See [ADR-0002](docs/adr/0002-taxonomy-seeding.md).

Pulse stores and serves only headlines, short excerpts, metadata and links, never full articles.
Market data from unofficial endpoints (added in M5) is for personal/internal use; operators should
switch to licensed feeds for anything else. Pulse identifies itself honestly and respects
`robots.txt` and rate limits.

## Licence

Apache-2.0.
