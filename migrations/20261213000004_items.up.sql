-- Items: a TimescaleDB hypertable chunked by month on published_at (ADR-0006).
-- Filterable fields are columns; `doc` holds the full API v1 Item JSON returned to clients.

CREATE TABLE items (
    id            uuid NOT NULL,
    published_at  timestamptz NOT NULL,
    item_type     text NOT NULL,
    source_id     text NOT NULL,
    title         text NOT NULL,
    summary       text,
    url           text,
    image_url     text,
    guid          text,
    ingested_at   timestamptz NOT NULL,
    updated_at    timestamptz NOT NULL,
    language      text NOT NULL,
    category      text,
    subcategory   text,
    tags          text[] NOT NULL DEFAULT '{}',
    continent     text,
    subregion     text,
    country       text,
    state         text,
    city          text,
    scope         text,
    geo           geography (Point, 4326),
    geo_precision text,
    sentiment     real,
    importance    real NOT NULL,
    cluster_id    uuid,
    doc           jsonb NOT NULL,
    PRIMARY KEY (id, published_at)
);
SELECT create_hypertable('items', by_range('published_at', INTERVAL '1 month'));

CREATE INDEX items_id_idx ON items (id);
CREATE INDEX items_source_idx ON items (source_id, published_at DESC);
CREATE INDEX items_type_idx ON items (item_type, published_at DESC);
CREATE INDEX items_country_idx ON items (country, published_at DESC);
CREATE INDEX items_category_idx ON items (category, published_at DESC);
CREATE INDEX items_language_idx ON items (language, published_at DESC);
CREATE INDEX items_cluster_idx ON items (cluster_id) WHERE cluster_id IS NOT NULL;
CREATE INDEX items_tags_idx ON items USING gin (tags);
CREATE INDEX items_geo_idx ON items USING gist (geo);

-- Dedupe keys (canonical URL hash, source+GUID hash). Kept outside the hypertable because a
-- unique constraint on a hypertable must include the time column.
CREATE TABLE item_keys (
    key          text PRIMARY KEY,
    item_id      uuid NOT NULL,
    published_at timestamptz NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX item_keys_item_idx ON item_keys (item_id);

-- Transactional outbox: written in the same transaction as the item, relayed to NATS ITEMS.
CREATE TABLE outbox (
    id           bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    item_id      uuid NOT NULL,
    subject      text NOT NULL,
    msg_id       text NOT NULL,
    payload      jsonb NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    published_at timestamptz,
    attempts     integer NOT NULL DEFAULT 0,
    last_error   text
);
CREATE INDEX outbox_pending_idx ON outbox (id) WHERE published_at IS NULL;
