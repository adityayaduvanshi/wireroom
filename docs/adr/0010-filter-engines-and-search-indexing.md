# ADR-0010: One filter, three engines; search fed by the outbox

- Status: accepted
- Date: 2026-12-13

## Context

The spec requires one filter language for REST, WebSocket, SSE and webhooks, compiled to SQL,
Meilisearch and an in-memory matcher that provably agree, plus search indexing that cannot drift
from the database.

## Decisions

1. **`Filter` lives in `wireroom-filter`**, not `wireroom-core` (PLAN.md had deferred it to core).
   The grammar, validation and all three compilers change together; keeping them in one crate
   keeps them in lockstep. `wireroom-core` stays the item model.
2. **The in-memory matcher is the reference semantics.** SQL uses only bound parameters
   (`QueryBuilder::push_bind`); Meilisearch expressions are escaped. A property test generates
   random items and filters and asserts identical result sets across all three. It found two
   real bugs during development (a reversed Meilisearch bounding-box corner order, and a cursor
   encoding issue in the API test).
3. **Engine selection**: structured filters run on Postgres with keyset pagination (stable under
   inserts); `q` runs on Meilisearch with offset pagination (bounded at 10,000 hits). If the search
   engine fails on a first page, full-text queries fall back to Postgres substring matching.
4. **Search is a second outbox consumer.** `outbox.indexed_at` is tracked independently of
   `published_at`; the enricher's indexer upserts batches and marks them indexed only after
   Meilisearch reports the task succeeded. `wireroom-admin search reindex` rebuilds into a fresh
   index and swaps it in atomically; `bootstrap` does this automatically when the index is empty.
5. **A small Meilisearch REST client instead of `meilisearch-sdk`.** The SDK pulls in
   `jsonwebtoken` (for tenant tokens Wireroom does not use) whose RSA/elliptic-curve dependencies
   carry open RustSec advisories, plus a second `reqwest` major version. Wireroom needs about a
   dozen endpoints (index, settings, documents, search, stats, tasks, swap), implemented in
   `wireroom-search` on the workspace's `reqwest` behind the same `SearchIndex` trait.
6. **Cursors** are HMAC-signed, opaque, and bound to the filter and sort, so they cannot be forged
   or replayed against another query.

## Consequences

- Adding a filter field means touching the wire format, validation and three compilers; the
  property test fails until all agree.
- `q` is the documented exception to cross-engine equality.
