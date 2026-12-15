-- no-transaction
-- Market quotes (M5, ADR-0016): every price observation in a TimescaleDB hypertable, compressed
-- after 7 days and kept 30 days; OHLC candles as continuous aggregates kept indefinitely; the
-- latest observation per symbol for /v1/quotes. (Continuous aggregates cannot be created inside
-- a transaction, hence `no-transaction`; every statement is idempotent.)

CREATE TABLE IF NOT EXISTS quotes (
    symbol       text NOT NULL,
    ts           timestamptz NOT NULL,
    kind         text NOT NULL,
    exchange     text,
    price        double precision NOT NULL,
    change       double precision,
    change_pct   double precision,
    volume       double precision,
    currency     text,
    market_state text,
    source_id    text NOT NULL,
    provider     text
);
SELECT create_hypertable('quotes', by_range('ts', INTERVAL '1 day'), if_not_exists => TRUE);
CREATE UNIQUE INDEX IF NOT EXISTS quotes_symbol_ts_idx ON quotes (symbol, ts DESC);

ALTER TABLE quotes SET (
    timescaledb.compress,
    timescaledb.compress_segmentby = 'symbol',
    timescaledb.compress_orderby = 'ts DESC'
);
SELECT add_compression_policy('quotes', INTERVAL '7 days', if_not_exists => TRUE);
SELECT add_retention_policy('quotes', INTERVAL '30 days', if_not_exists => TRUE);

CREATE MATERIALIZED VIEW IF NOT EXISTS quotes_1m
WITH (timescaledb.continuous, timescaledb.materialized_only = false) AS
SELECT symbol, time_bucket(INTERVAL '1 minute', ts) AS bucket,
       first(price, ts) AS open, max(price) AS high, min(price) AS low, last(price, ts) AS close,
       last(volume, ts) AS volume, count(*) AS ticks
FROM quotes GROUP BY symbol, bucket WITH NO DATA;
SELECT add_continuous_aggregate_policy('quotes_1m', start_offset => INTERVAL '3 hours',
    end_offset => INTERVAL '1 minute', schedule_interval => INTERVAL '1 minute', if_not_exists => TRUE);

CREATE MATERIALIZED VIEW IF NOT EXISTS quotes_5m
WITH (timescaledb.continuous, timescaledb.materialized_only = false) AS
SELECT symbol, time_bucket(INTERVAL '5 minutes', ts) AS bucket,
       first(price, ts) AS open, max(price) AS high, min(price) AS low, last(price, ts) AS close,
       last(volume, ts) AS volume, count(*) AS ticks
FROM quotes GROUP BY symbol, bucket WITH NO DATA;
SELECT add_continuous_aggregate_policy('quotes_5m', start_offset => INTERVAL '12 hours',
    end_offset => INTERVAL '5 minutes', schedule_interval => INTERVAL '5 minutes', if_not_exists => TRUE);

CREATE MATERIALIZED VIEW IF NOT EXISTS quotes_1h
WITH (timescaledb.continuous, timescaledb.materialized_only = false) AS
SELECT symbol, time_bucket(INTERVAL '1 hour', ts) AS bucket,
       first(price, ts) AS open, max(price) AS high, min(price) AS low, last(price, ts) AS close,
       last(volume, ts) AS volume, count(*) AS ticks
FROM quotes GROUP BY symbol, bucket WITH NO DATA;
SELECT add_continuous_aggregate_policy('quotes_1h', start_offset => INTERVAL '3 days',
    end_offset => INTERVAL '1 hour', schedule_interval => INTERVAL '15 minutes', if_not_exists => TRUE);

CREATE MATERIALIZED VIEW IF NOT EXISTS quotes_1d
WITH (timescaledb.continuous, timescaledb.materialized_only = false) AS
SELECT symbol, time_bucket(INTERVAL '1 day', ts) AS bucket,
       first(price, ts) AS open, max(price) AS high, min(price) AS low, last(price, ts) AS close,
       last(volume, ts) AS volume, count(*) AS ticks
FROM quotes GROUP BY symbol, bucket WITH NO DATA;
SELECT add_continuous_aggregate_policy('quotes_1d', start_offset => INTERVAL '7 days',
    end_offset => INTERVAL '1 hour', schedule_interval => INTERVAL '1 hour', if_not_exists => TRUE);

CREATE TABLE IF NOT EXISTS quote_latest (
    symbol     text PRIMARY KEY,
    kind       text NOT NULL,
    ts         timestamptz NOT NULL,
    doc        jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS quote_latest_kind_idx ON quote_latest (kind);
