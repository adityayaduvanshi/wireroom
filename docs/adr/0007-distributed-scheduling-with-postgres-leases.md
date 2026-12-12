# ADR-0007: Distributed poll scheduling with Postgres leases

- Status: accepted
- Date: 2026-12-13

## Context

Several ingest replicas must not poll the same source at once, and per-source state (validators,
seen ids, adaptive interval, failures, circuit breaker) must survive restarts and be visible.

## Options

1. Redis locks per source plus a separate state store.
2. Consistent-hash partitioning of sources across replicas: needs membership/rebalancing.
3. Postgres as the scheduler: `source_state.next_poll_at` plus a lease column, claimed with
   `UPDATE ... FROM (SELECT ... FOR UPDATE SKIP LOCKED)`.

## Decision

Option 3. Every replica ticks (`ingest.tick`), claims up to its free concurrency of due sources
it knows, sets `lease_owner`/`lease_until`, polls, then records success/failure in one `UPDATE`
that also releases the lease and sets the next poll time. Expired leases (crashed replica) are
reclaimable after `ingest.lease`. Health is read from the same row.

## Consequences

- No extra infrastructure; scheduling state is transactional and inspectable with SQL.
- Load per tick is one small indexed query per replica (fine for thousands of sources).
- Per-domain *rate limits* still use Redis because they span many sources on one domain.
