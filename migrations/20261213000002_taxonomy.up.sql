-- Taxonomy tables. Content is owned by config/taxonomy/*.yaml and written by
-- `wireroom-admin taxonomy sync`; the API reads it from here.

CREATE TABLE continents (
    id   text PRIMARY KEY CHECK (id ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    name text NOT NULL,
    m49  text CHECK (m49 ~ '^[0-9]{3}$')
);

CREATE TABLE subregions (
    id           text PRIMARY KEY CHECK (id ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    name         text NOT NULL,
    m49          text NOT NULL CHECK (m49 ~ '^[0-9]{3}$'),
    continent_id text NOT NULL REFERENCES continents (id),
    parent_id    text REFERENCES subregions (id) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX subregions_continent_idx ON subregions (continent_id);
CREATE INDEX subregions_parent_idx ON subregions (parent_id);

CREATE TABLE languages (
    code     text PRIMARY KEY CHECK (code ~ '^[a-z]{2}$'),
    name     text NOT NULL,
    iso639_3 text
);

CREATE TABLE countries (
    code         text PRIMARY KEY CHECK (code ~ '^[A-Z]{2}$'),
    alpha3       text NOT NULL CHECK (alpha3 ~ '^[A-Z]{3}$'),
    numeric      text,
    name         text NOT NULL,
    continent_id text NOT NULL REFERENCES continents (id),
    subregion_id text REFERENCES subregions (id),
    centroid     geography (Point, 4326),
    languages    text[] NOT NULL DEFAULT '{}',
    capital      text,
    population   bigint CHECK (population >= 0),
    geoname_id   integer
);
CREATE INDEX countries_continent_idx ON countries (continent_id);
CREATE INDEX countries_subregion_idx ON countries (subregion_id);

CREATE TABLE categories (
    id         text PRIMARY KEY CHECK (id ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    name       text NOT NULL,
    iptc_code  text UNIQUE CHECK (iptc_code ~ '^medtop:[0-9]{8}$'),
    parent_id  text REFERENCES categories (id) DEFERRABLE INITIALLY DEFERRED,
    aliases    text[] NOT NULL DEFAULT '{}',
    definition text
);
CREATE INDEX categories_parent_idx ON categories (parent_id);

CREATE TABLE blocs (
    id    text PRIMARY KEY CHECK (id ~ '^[A-Z0-9]{1,16}$'),
    name  text NOT NULL,
    as_of date,
    note  text
);

CREATE TABLE bloc_members (
    bloc_id      text NOT NULL REFERENCES blocs (id) ON DELETE CASCADE,
    country_code text NOT NULL REFERENCES countries (code) ON DELETE CASCADE,
    PRIMARY KEY (bloc_id, country_code)
);
CREATE INDEX bloc_members_country_idx ON bloc_members (country_code);
