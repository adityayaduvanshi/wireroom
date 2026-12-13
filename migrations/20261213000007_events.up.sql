-- World events (M4b): event fields as columns so layers and filters can use indexes, and the
-- event footprint (point, track or polygon) as PostGIS geography for spatial layer queries.

ALTER TABLE items
    ADD COLUMN event_kind    text,
    ADD COLUMN severity      real,
    ADD COLUMN event_status  text,
    ADD COLUMN event_ends_at timestamptz,
    ADD COLUMN footprint     geography;

UPDATE items SET
    event_kind    = doc->'event'->>'kind',
    severity      = (doc->'event'->>'severity')::real,
    event_status  = doc->'event'->>'status',
    event_ends_at = (doc->'event'->>'ends_at')::timestamptz,
    footprint     = CASE WHEN doc->'event'->'geometry' IS NULL THEN NULL
                         ELSE ST_GeomFromGeoJSON(doc->'event'->>'geometry')::geography END
WHERE doc ? 'event';

CREATE INDEX items_event_idx ON items (event_kind, published_at DESC) WHERE event_kind IS NOT NULL;
CREATE INDEX items_footprint_idx ON items USING gist (footprint) WHERE footprint IS NOT NULL;
