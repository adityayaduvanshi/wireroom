-- Extensions used across the schema. The timescale/timescaledb-ha image ships all three and
-- preloads timescaledb.
CREATE EXTENSION IF NOT EXISTS timescaledb;
CREATE EXTENSION IF NOT EXISTS postgis;
CREATE EXTENSION IF NOT EXISTS pg_trgm;
