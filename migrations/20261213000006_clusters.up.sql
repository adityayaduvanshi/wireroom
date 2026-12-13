-- Story clusters (same story across outlets) and the key terms used to find them.

CREATE TABLE clusters (
    id                 uuid PRIMARY KEY,
    created_at         timestamptz NOT NULL DEFAULT now(),
    updated_at         timestamptz NOT NULL DEFAULT now(),
    first_published_at timestamptz NOT NULL,
    last_published_at  timestamptz NOT NULL,
    item_count         integer NOT NULL,
    source_count       integer NOT NULL,
    lead_item_id       uuid NOT NULL,
    title              text NOT NULL,
    category           text,
    country            text,
    top_importance     real NOT NULL
);
CREATE INDEX clusters_last_published_idx ON clusters (last_published_at DESC);

-- Key terms of recent items (pruned with the items they belong to).
CREATE TABLE item_terms (
    item_id      uuid NOT NULL,
    published_at timestamptz NOT NULL,
    term         text NOT NULL,
    PRIMARY KEY (item_id, term)
);
CREATE INDEX item_terms_term_idx ON item_terms (term, published_at);

-- Small key/value store for operational state (e.g. the enrichment data fingerprint).
CREATE TABLE settings (
    key        text PRIMARY KEY,
    value      text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
