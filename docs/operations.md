# Operations

This guide grows with each milestone. It currently covers the M0 foundation.

## Services and ports

| Service | Public port | Ops port (`/healthz`, `/readyz`, `/metrics`) |
|---|---|---|
| `wireroom-gateway` | 8080 (host: `WIREROOM_GATEWAY_PORT`) | 9103 |
| `dashboard` (nginx) | 3000 (host: `WIREROOM_DASHBOARD_PORT`) | `/healthz` on the same port |
| `wireroom-ingest` | — | 9101 |
| `wireroom-enricher` | — | 9102 |
| `wireroom-intel-worker` | — (admin API 9190, host loopback only) | 9104 |
| PostgreSQL | host 55432 (`WIREROOM_POSTGRES_PORT`) | — |
| NATS | 4222 (monitoring 8222) | — |
| Meilisearch | 7700 | — |
| Redis | 6379 | — |

Host ports are bound to `127.0.0.1` except the gateway's and the dashboard's public ports.

The dashboard container proxies `/v1` (including WebSocket and SSE), `/openapi.json` and `/docs`
to `WIREROOM_GATEWAY_UPSTREAM` (default `gateway:8080`). Behind it, every browser shares the
dashboard's IP for per-IP limits unless the gateway lists the dashboard network in
`gateway.rate_limit.trusted_proxies`.

## Start, stop, inspect

```bash
docker compose up -d --build          # full stack
docker compose ps                      # health status
docker compose logs -f gateway         # JSON logs
docker compose down                    # stop (keeps volumes)
docker compose down -v                 # stop and delete all data
scripts/smoke.sh                       # end-to-end smoke test
```

Optional profiles: `--profile llm` (Ollama), `--profile translate` (LibreTranslate),
`--profile observability` (Prometheus on :9090, Grafana on :3001).

## Release step: migrations and taxonomy

The one-shot `migrate` service runs `wireroom-admin bootstrap` (apply migrations, then sync the
taxonomy). Every Wireroom service waits for it to succeed. Manually:

```bash
docker compose run --rm migrate wireroom-admin migrate run
docker compose run --rm migrate wireroom-admin migrate revert     # undo the latest migration
docker compose run --rm migrate wireroom-admin taxonomy sync
docker compose run --rm migrate wireroom-admin config check       # print effective config, secrets redacted
```

## Map placement backfill

The enricher gives items with a country but no coordinates a jittered country-centroid point
(`geo_precision: country`). `wireroom-admin items backfill-geo` does the same for items stored
before that stage existed; `bootstrap` runs it (idempotent, a no-op once done). The search index
follows via the outbox; live subscribers are not notified.

## Search index

The enricher indexes every stored item into Meilisearch through the outbox (`outbox.indexed_at`);
`/v1/system/status` shows `pipeline.outbox_unindexed` and `search.documents`.

```bash
docker compose run --rm migrate wireroom-admin search stats
docker compose run --rm migrate wireroom-admin search reindex   # rebuild from Postgres, atomic swap
```

`bootstrap` (the compose `migrate` job) reindexes automatically when the index is empty but items
exist, e.g. on a fresh Meilisearch volume.

## Scaling

All services are stateless; scale with `docker compose up -d --scale enricher=3`.

* **Ingest**: replicas share sources through Postgres leases (ADR-0007); per-domain fetch limits
  live in Redis.
* **Enricher**: a JetStream queue consumer; add replicas freely. The outbox relay and search
  indexer run in every replica and claim rows with `SKIP LOCKED`.
* **Gateway**: put any number of replicas behind a load balancer, no sticky sessions. Each replica
  subscribes only to the NATS subjects its own WebSocket/SSE clients need (ADR-0011). Rate limits
  are shared via Redis; per-IP *connection* limits are per replica. On deploys, clients get a
  `reconnect` frame and resume with `since`.
* Real-time metrics: `wireroom_realtime_connections`, `wireroom_realtime_subscriptions`,
  `wireroom_realtime_bus_subjects`, `wireroom_realtime_dropped_total`,
  `wireroom_realtime_slow_disconnects_total`, `wireroom_realtime_deliveries_total`.

## Data retention

Retention times are set on the dashboard's **`/admin` page** (http://localhost:3000/admin), in a
browser on the machine running Wireroom: the page calls the admin API of
`wireroom-intel-worker` on `127.0.0.1:9190`, which other machines cannot reach (ADR-0017).
`retention.defaults` in `config/default.yaml` applies until a target is changed there.

* **Presets**: *Free tier (500 MB)* keeps 2 days of news, 30 minutes of flights, 1 day of ended
  events, 3 days of ticks; *Balanced* keeps a month; *Keep everything* deletes only plumbing.
* **Quota and pressure**: set the plan's quota (e.g. 500 MB). Above `pressure_pct` (85%) of it,
  news, flights, events and ticks are kept half as long until the database is below again.
* **Preview**: every change shows the rows the next run would delete and the projected size; saving
  asks for confirmation and is logged (change log on the page, `retention_changes` table).
* **Run now** runs the job immediately; otherwise it runs every `retention.interval` (10 min).
  *Pause deletion* stops deleting (daily counters are still collected).
* Deleted space is reused by new rows; Postgres files do not shrink. To return space to the OS,
  run `VACUUM FULL` on the large tables during a quiet period (it locks them).
* Metrics: `wireroom_retention_deleted_total{target}`, `wireroom_database_bytes`,
  `wireroom_retention_pressure`, `wireroom_retention_run_seconds`.

Never publish port 9190 beyond the host's loopback: the admin API has no authentication.

## Backup and restore (PostgreSQL)

```bash
docker compose exec -T postgres pg_dump -U wireroom -Fc wireroom > wireroom-$(date +%F).dump
docker compose exec -T postgres pg_restore -U wireroom -d wireroom --clean --if-exists < wireroom-YYYY-MM-DD.dump
```

TimescaleDB hypertables need `timescaledb_pre_restore()` / `timescaledb_post_restore()` around a
restore once hypertables exist (M5); the full runbook lands in M8.

## Updating the taxonomy

1. `scripts/seed_taxonomy.sh` (add `--refresh` to re-download sources), or edit
   `config/taxonomy/blocs.yaml` / add `config/taxonomy/custom_categories.yaml`.
2. `cargo run -p wireroom-admin -- taxonomy validate`
3. Commit, deploy, run `wireroom-admin taxonomy sync`.

## Troubleshooting

- **`/readyz` returns 503**: the JSON body lists each check with its error. A `postgres` failure
  usually means the database is unreachable or credentials are wrong (`WIREROOM__DATABASE__URL`).
- **Port already in use**: set `WIREROOM_POSTGRES_PORT` / `WIREROOM_GATEWAY_PORT` in `.env`.
- **Config errors at startup**: the process prints every invalid field; `wireroom-admin config check`
  shows the merged result.
