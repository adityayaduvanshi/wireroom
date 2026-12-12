-- Source definitions (mirrored from config/sources/*.yaml by wireroom-ingest) and per-source
-- scheduling/health state. Health lives in source_state (one row per source) rather than a
-- separate table: it is written by the same statement that releases the poll lease.

CREATE TABLE sources (
    id          text PRIMARY KEY,
    kind        text NOT NULL,
    name        text NOT NULL,
    domain      text,
    url         text,
    enabled     boolean NOT NULL,
    definition  jsonb NOT NULL,
    config_hash text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    removed_at  timestamptz
);

CREATE TABLE source_state (
    source_id            text PRIMARY KEY REFERENCES sources (id) ON DELETE CASCADE,
    next_poll_at         timestamptz NOT NULL DEFAULT now(),
    interval_ms          bigint NOT NULL CHECK (interval_ms > 0),
    lease_owner          text,
    lease_until          timestamptz,
    etag                 text,
    last_modified        text,
    seen_guids           text[] NOT NULL DEFAULT '{}',
    consecutive_failures integer NOT NULL DEFAULT 0,
    circuit_open_until   timestamptz,
    last_attempt_at      timestamptz,
    last_success_at      timestamptz,
    last_error_at        timestamptz,
    last_error           text,
    last_error_kind      text,
    last_status          integer,
    last_latency_ms      integer,
    last_new_items       integer,
    polls_total          bigint NOT NULL DEFAULT 0,
    failures_total       bigint NOT NULL DEFAULT 0,
    items_total          bigint NOT NULL DEFAULT 0
);
CREATE INDEX source_state_due_idx ON source_state (next_poll_at);
