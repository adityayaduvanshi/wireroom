-- Data retention (ADR-0017): operator overrides of the YAML retention defaults, an audit log of
-- changes, run history, a queue of search-index deletions (so Postgres and Meilisearch never
-- drift), and daily counters that outlive the items they summarize.

-- One row per target the operator has changed; `keep_for_secs` NULL keeps data forever.
-- Targets without a row use the YAML default.
CREATE TABLE retention_policies (
    target        text PRIMARY KEY,
    keep_for_secs bigint CHECK (keep_for_secs IS NULL OR keep_for_secs > 0),
    updated_at    timestamptz NOT NULL DEFAULT now()
);

-- Singleton row with the remaining settings; absent until first saved.
CREATE TABLE retention_settings (
    id           boolean PRIMARY KEY DEFAULT true CHECK (id),
    paused       boolean NOT NULL,
    quota_bytes  bigint CHECK (quota_bytes IS NULL OR quota_bytes > 0),
    pressure_pct smallint NOT NULL CHECK (pressure_pct BETWEEN 50 AND 99),
    updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE retention_changes (
    id        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at        timestamptz NOT NULL DEFAULT now(),
    field     text NOT NULL,
    old_value text,
    new_value text,
    client    text
);

CREATE TABLE retention_runs (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    started_at  timestamptz NOT NULL,
    finished_at timestamptz NOT NULL,
    trigger     text NOT NULL,
    paused      boolean NOT NULL,
    pressure    boolean NOT NULL,
    db_bytes    bigint NOT NULL,
    deleted     jsonb NOT NULL,
    error       text
);
CREATE INDEX retention_runs_started_idx ON retention_runs (started_at DESC);

-- Item ids deleted from Postgres whose search documents still have to be removed. Written in
-- the same statement as the deletion and drained by the retention job.
CREATE TABLE search_deletions (
    item_id   uuid PRIMARY KEY,
    queued_at timestamptz NOT NULL DEFAULT now()
);

-- Daily counters of non-event items per type, country and category ('' = unknown), added up
-- incrementally from newly ingested items (watermark in `settings`, key `stats.ingested_through`).
CREATE TABLE daily_stats (
    day            date NOT NULL,
    item_type      text NOT NULL,
    country        text NOT NULL,
    category       text NOT NULL,
    items          integer NOT NULL,
    negative       integer NOT NULL,
    sentiment_sum  double precision NOT NULL,
    sentiment_n    integer NOT NULL,
    importance_sum double precision NOT NULL,
    PRIMARY KEY (day, item_type, country, category)
);

-- Incremental counting scans items by ingestion time; ingestion order follows physical order,
-- so a BRIN index is enough and costs a few pages.
CREATE INDEX items_ingested_brin ON items USING brin (ingested_at);
-- Pruning flights and events by last update.
CREATE INDEX items_event_updated_idx ON items (event_kind, updated_at) WHERE item_type = 'event';
-- Dedupe keys outlive their items (so a deleted article is not imported again); `orphaned_at` is
-- set when the item is deleted and the key is pruned once it is older than the retention time.
ALTER TABLE item_keys ADD COLUMN orphaned_at timestamptz;
CREATE INDEX item_keys_orphaned_idx ON item_keys (orphaned_at) WHERE orphaned_at IS NOT NULL;

-- Quote tick retention is now applied by the retention job (configurable); the 1h and 1d candle
-- refresh windows are shortened (1 day and 50 hours; a window must span two buckets) so ticks may be kept for as little as 3 days without the
-- refresh rewriting older candles from incomplete data.
SELECT remove_retention_policy('quotes', if_exists => TRUE);
SELECT remove_continuous_aggregate_policy('quotes_1h', if_exists => TRUE);
SELECT add_continuous_aggregate_policy('quotes_1h', start_offset => INTERVAL '1 day',
    end_offset => INTERVAL '1 hour', schedule_interval => INTERVAL '15 minutes');
SELECT remove_continuous_aggregate_policy('quotes_1d', if_exists => TRUE);
SELECT add_continuous_aggregate_policy('quotes_1d', start_offset => INTERVAL '50 hours',
    end_offset => INTERVAL '1 hour', schedule_interval => INTERVAL '1 hour');
