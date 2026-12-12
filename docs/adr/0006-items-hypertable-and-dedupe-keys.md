# ADR-0006: Items as a TimescaleDB hypertable with separate dedupe keys

- Status: accepted
- Date: 2026-12-13

## Context

The spec asks for `items` partitioned by month on `published_at`, a PostGIS point column, and
idempotent upserts on canonical URL hash / source+GUID.

## Options

1. Native declarative partitioning: a job must create future monthly partitions; unique
   constraints must include `published_at`.
2. TimescaleDB hypertable with 1-month chunks: chunks are created automatically, retention is
   `drop_chunks`, same rule that unique indexes include the time column.

## Decision

Option 2: `items` is a hypertable chunked by month on `published_at`
(`PRIMARY KEY (id, published_at)`). Because a dedupe key cannot be unique across chunks unless it
includes `published_at`, dedupe keys live in a separate plain table `item_keys (key PRIMARY KEY,
item_id, published_at)`:

- `url:<sha256(canonical url)>` (catches the same article from several feeds of one outlet),
- `guid:<source>:<sha256(guid)>`,
- `title:<source>:<sha256(title|date)>` only when neither exists.

`upsert_item` takes transaction-scoped advisory locks on the keys (sorted, so no deadlocks),
reuses the stored id / `published_at` / `ingested_at` of an existing item, updates only when
content changed, and writes an outbox row in the same transaction.

Filter fields are columns; `doc jsonb` stores the full API v1 `Item`, so reads never re-assemble it.

## Consequences

- `published_at` of a stored item never changes (moving rows between chunks is avoided).
- `GET /v1/items/{id}` uses the non-unique `items_id_idx` across chunks.
- Retention (M8) can drop whole months cheaply; `item_keys` needs matching cleanup.
