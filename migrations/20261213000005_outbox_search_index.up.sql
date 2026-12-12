-- Search indexing is a second consumer of the outbox: rows are relayed to NATS (published_at)
-- and indexed into Meilisearch (indexed_at) independently.
ALTER TABLE outbox
    ADD COLUMN indexed_at     timestamptz,
    ADD COLUMN index_attempts integer NOT NULL DEFAULT 0,
    ADD COLUMN index_error    text;
CREATE INDEX outbox_unindexed_idx ON outbox (id) WHERE indexed_at IS NULL;
