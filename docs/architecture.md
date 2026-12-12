# Architecture

Wireroom is API-first: a set of stateless Rust services around a message bus, with PostgreSQL as the
source of truth and Meilisearch for filtering and search. The dashboard is just one API client.

## Data flow

```mermaid
flowchart LR
    S[Sources<br/>RSS, GDELT, quotes, events] -->|poll / stream| I[wireroom-ingest]
    I -->|RawItem| R[(NATS stream RAW)]
    R --> E[wireroom-enricher<br/>N replicas]
    E -->|upsert + outbox| P[(PostgreSQL<br/>TimescaleDB + PostGIS)]
    P -->|outbox relay| M[(Meilisearch)]
    P -->|outbox relay| T[(NATS stream ITEMS)]
    T --> G[wireroom-gateway<br/>N replicas]
    M --> G
    P --> G
    G -->|REST / WS / SSE / MCP| C[Clients and dashboard]
    W[wireroom-intel-worker] --> P
    W -->|briefs, signals| T
    RD[(Redis)] --- G
    RD --- I
```

## Crates

| Crate | Role | Depends on |
|---|---|---|
| `wireroom-core` | Domain types, no I/O | — |
| `wireroom-config` | Config + taxonomy loading/validation | core |
| `wireroom-telemetry` | Logs, metrics, ops endpoints, readiness, service bootstrap | config |
| `wireroom-storage` | Postgres pool, migrations, repositories | core, config, telemetry |
| `wireroom-testkit` | Test containers | — |

Services (`services/*`) depend on crates, never on each other. Later crates (`wireroom-bus`,
`wireroom-sources`, `wireroom-enrich`, `wireroom-filter`, `wireroom-search`, `wireroom-geo`, `wireroom-intel`,
`wireroom-mcp`) are added in the milestone that needs them (see `PLAN.md`).

## Service anatomy

Every long-running binary follows the same lifecycle (`wireroom_telemetry::ServiceContext`):

```mermaid
sequenceDiagram
    participant P as Process
    participant C as ServiceContext
    P->>C: bootstrap(name, version)
    C->>C: load config (default.yaml → <env>.yaml → WIREROOM__* env)
    C->>C: validate, init JSON logging, install Prometheus recorder
    C->>C: wire SIGINT/SIGTERM → cancellation token
    P->>P: build lazy DB pool, register readiness checks
    P->>P: serve ops listener (/healthz, /readyz, /metrics)
    P->>P: run workload until cancelled
    P->>P: set readiness = draining, finish in-flight work, close pools
```

## Storage

- Migrations live in `migrations/` as reversible `up`/`down` pairs, are embedded in the binaries
  (`sqlx::migrate!`) and applied by `wireroom-admin migrate run` (the compose `migrate` job) or, in
  development, by `wireroom-enricher` on startup.
- Queries use `sqlx::query!` (checked at compile time against the schema). Offline data for builds
  without a database is committed in `.sqlx/`. Regenerate it with `cargo sqlx prepare --workspace`
  after changing a query.
- Taxonomy tables mirror `config/taxonomy/*.yaml`; `wireroom-admin taxonomy sync` upserts every entry
  and deletes removed ones in a single transaction.

## Configuration

`config/default.yaml` → `config/<WIREROOM_ENV>.yaml` → environment variables `WIREROOM__SECTION__KEY`.
Unknown keys are rejected; values are validated at startup with readable errors. Secrets are only
read from environment variables and are redacted in debug output and `wireroom-admin config check`.
