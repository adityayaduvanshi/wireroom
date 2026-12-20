-- Restored policies start after a delay, so their first run cannot race a following revert of
-- migration 0008 (which drops the aggregates).
SELECT remove_continuous_aggregate_policy('quotes_1d', if_exists => TRUE);
SELECT add_continuous_aggregate_policy('quotes_1d', start_offset => INTERVAL '7 days',
    end_offset => INTERVAL '1 hour', schedule_interval => INTERVAL '1 hour',
    initial_start => now() + INTERVAL '10 minutes');
SELECT remove_continuous_aggregate_policy('quotes_1h', if_exists => TRUE);
SELECT add_continuous_aggregate_policy('quotes_1h', start_offset => INTERVAL '3 days',
    end_offset => INTERVAL '1 hour', schedule_interval => INTERVAL '15 minutes',
    initial_start => now() + INTERVAL '10 minutes');
SELECT add_retention_policy('quotes', INTERVAL '30 days', if_not_exists => TRUE);

DROP INDEX IF EXISTS item_keys_orphaned_idx;
ALTER TABLE item_keys DROP COLUMN IF EXISTS orphaned_at;
DROP INDEX IF EXISTS items_event_updated_idx;
DROP INDEX IF EXISTS items_ingested_brin;
DROP TABLE IF EXISTS daily_stats;
DROP TABLE IF EXISTS search_deletions;
DROP TABLE IF EXISTS retention_runs;
DROP TABLE IF EXISTS retention_changes;
DROP TABLE IF EXISTS retention_settings;
DROP TABLE IF EXISTS retention_policies;
