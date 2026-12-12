DROP INDEX IF EXISTS outbox_unindexed_idx;
ALTER TABLE outbox
    DROP COLUMN IF EXISTS index_error,
    DROP COLUMN IF EXISTS index_attempts,
    DROP COLUMN IF EXISTS indexed_at;
