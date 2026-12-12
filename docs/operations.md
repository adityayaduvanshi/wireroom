# Operations

This guide grows with each milestone. It currently covers the M0 foundation.

## Services and ports

| Service | Public port | Ops port (`/healthz`, `/readyz`, `/metrics`) |
|---|---|---|
| `wireroom-gateway` | 8080 (host: `WIREROOM_GATEWAY_PORT`) | 9103 |
| `wireroom-ingest` | — | 9101 |
| `wireroom-enricher` | — | 9102 |
| `wireroom-intel-worker` | — | 9104 |
| PostgreSQL | host 55432 (`WIREROOM_POSTGRES_PORT`) | — |
| NATS | 4222 (monitoring 8222) | — |
| Meilisearch | 7700 | — |
| Redis | 6379 | — |

Host ports are bound to `127.0.0.1` except the gateway's public port.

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

All services are stateless; scale with `docker compose up -d --scale enricher=3`. The gateway and
workers keep no local state beyond in-memory caches. Multi-replica correctness for scheduling,
rate limits and WebSocket fan-out arrives with M1-M3.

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
