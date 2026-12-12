DROP EXTENSION IF EXISTS pg_trgm;
DROP EXTENSION IF EXISTS postgis;
-- timescaledb is intentionally left installed: TimescaleDB only allows
-- `DROP EXTENSION timescaledb` as the first command of a fresh session (it cannot run inside a
-- pooled migration connection). Drop it manually with `psql -X -c 'DROP EXTENSION timescaledb'`.
