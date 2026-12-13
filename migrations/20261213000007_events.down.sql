DROP INDEX IF EXISTS items_footprint_idx;
DROP INDEX IF EXISTS items_event_idx;
ALTER TABLE items
    DROP COLUMN IF EXISTS footprint,
    DROP COLUMN IF EXISTS event_ends_at,
    DROP COLUMN IF EXISTS event_status,
    DROP COLUMN IF EXISTS severity,
    DROP COLUMN IF EXISTS event_kind;
