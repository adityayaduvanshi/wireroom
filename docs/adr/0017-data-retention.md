# ADR-0017: Data retention and the admin page

Status: accepted (asked for by the project owner, who plans a 500 MB hosted free database plan)

## Context

Postgres grew about 125 MB a day (news, event revisions, outbox, story terms, dedupe keys) and
nothing was ever deleted except quote ticks (TimescaleDB policy, 30 days) and relayed outbox rows
(24 h). A free hosted plan (e.g. Supabase, 500 MB) fills in days. The owner wants to choose how
long data is kept from a page, not by editing YAML. There is no authentication in this version
(spec §10), and admin capabilities must never be on the public listener (spec §9).

## Decision

* **Targets.** Retention is set per kind of data: news (by publication time), flights (by last
  update), events (once over, by last update; events still marked active and with no end are kept
  until 30 days after their last update), quote ticks, candles, dedupe keys of deleted items,
  relayed outbox rows and daily counters. Each has bounds (e.g. news ≥ 6 h, ticks ≥ 3 days because
  candle refresh windows reach 50 hours back); some cannot be kept forever (flights, outbox).
* **Defaults in YAML, overrides in the database.** `retention.defaults` applies until the operator
  changes a target on the page; changes are stored (`retention_policies`, `retention_settings`)
  and logged field by field with the client address (`retention_changes`).
* **The job runs in `wireroom-intel-worker`** every `retention.interval` (10 min) and on demand,
  under a Postgres advisory lock (one run at a time across replicas). Deletes are batched
  (`LIMIT batch_size`, at most `max_rows_per_run` per target per run) so locks stay short. Each
  deleting statement also queues the item ids in `search_deletions`, drained into Meilisearch by
  the same run, so search never lists items Postgres no longer has. Quote ticks and candles use
  TimescaleDB `drop_chunks`; the old Timescale retention policy on `quotes` is removed.
* **Deleted articles stay deleted.** Dedupe keys outlive their items (`item_keys.orphaned_at`); a
  re-polled article whose key is known but whose item is gone is skipped (`UpsertOutcome::Expired`)
  instead of being imported again. Flight keys are deleted with the aircraft (a later sighting is
  new).
* **Counters outlive items.** Before deleting, the job adds newly ingested news to `daily_stats`
  (per day, type, country, category: items, negative sentiment, sentiment and importance sums), so
  M5b's Signal Index baselines (7/30 days) still work with short retention.
* **Storage pressure.** With a quota set, once the database passes `pressure_pct` of it, news,
  flights, events and ticks are kept half as long (never below their minimum) until it is below
  again. Postgres reuses freed space rather than shrinking files, so this stops growth first.
* **Admin API, loopback only.** `wireroom-intel-worker` serves `/admin/retention*` on
  `admin.listen` (`127.0.0.1:9190`; in docker compose the container listens on all interfaces and
  the port is published only on the host's loopback). It answers only `Host` names listed in
  `admin.allowed_hosts` (DNS rebinding), allows CORS only from `admin.allowed_origins` (never
  `*`), and every write needs a JSON body, so a web page on another origin cannot change settings
  from the operator's browser. The page is the dashboard's `/admin` route, calling the admin API
  directly (`VITE_ADMIN_URL`); the dashboard's nginx does not proxy it. A read-only summary is
  public at `GET /v1/system/storage`.

## Alternatives

* **Admin page behind the public gateway with a shared secret**: adds authentication, which the
  spec defers; one leaked secret would let anyone delete data.
* **Daily partitions + `DROP`** instead of batched `DELETE`: frees space immediately, but items
  are a TimescaleDB hypertable with monthly chunks and the spec requires TimescaleDB; revisit in
  the free-tier (Supabase) profile, where TimescaleDB is unavailable and `pg_partman` is.
* **`pg_cron` inside the database**: keeps deleting while services are down, but needs the
  extension and duplicates the search clean-up in SQL; the worker is always running anyway.

## Consequences

* Default retention for news is now 30 days (was unlimited); flights 1 hour; ended events 30 days.
* Projections on the page ("settles at ≈ X MB") are estimates: a day's growth × retention days ×
  average row size per target.
* Space freed by `DELETE` is reused, not returned to the OS; `VACUUM FULL` (locking) returns it.
