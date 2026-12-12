# Sources

Sources are data, not code. Every file under `config/sources/` (searched recursively) holds a YAML
list of source definitions. With `sources.watch: true` (the default), `wireroom-ingest` notices file
changes within a few seconds and adds, updates or removes sources **without a restart**. A broken
edit is rejected and the previous definitions stay active, with an error in the logs and in
`wireroom_ingest_reloads_total{result="error"}`.

## Add a feed (no code change)

1. Append an entry to the matching file, e.g. `config/sources/by_country/europe_west.yaml`:

   ```yaml
   - id: example-news            # unique, a-z 0-9 - _ .
     type: rss                   # adapter; rss covers RSS 0.9x/1.0/2.0, Atom and JSON Feed
     name: "Example News"
     url: "https://example.com/rss.xml"
     defaults:
       language: de              # expected language (detection may override)
       category: politics        # optional; IPTC slug or alias (see /v1/taxonomy/categories)
       region: { country: DE }   # fills continent/subregion from the taxonomy
       scope: national           # local | national | international
     reliability_tier: 2         # 1 (wire services, public broadcasters) .. 5
     poll:                       # optional; defaults to fetch.poll
       min_interval: 5m
       max_interval: 1h
     enabled: true               # optional
   ```

2. Check it before deploying. This fetches and parses the feed once, respects robots.txt, and
   publishes nothing:

   ```bash
   cargo run -p wireroom-admin -- sources validate
   cargo run -p wireroom-admin -- sources check example-news
   ```

3. Save the file. A running ingest picks it up; first polls of new sources are spread over
   `fetch.poll.min_interval`.

## Source health

```bash
cargo run -p wireroom-admin -- sources list            # all sources
cargo run -p wireroom-admin -- sources list --problems # degraded / circuit_open / pending
```

| Status | Meaning |
|---|---|
| `ok` | last poll succeeded |
| `degraded` | recent failures; retries back off exponentially from `min_interval` |
| `circuit_open` | `fetch.circuit_breaker.failure_threshold` failures in a row; parked for `cooldown` |
| `pending` | not polled yet |
| `disabled` | `enabled: false` |

Prometheus: `wireroom_ingest_polls_total{source,outcome,error_kind}`,
`wireroom_ingest_fetch_seconds{source}`, `wireroom_ingest_items_total{source}`,
`wireroom_ingest_last_success_timestamp_seconds{source}`, `wireroom_ingest_circuit_open{source}`.

## How polling works

* **Distributed scheduling**: each ingest replica claims due sources from `source_state` with
  `FOR UPDATE SKIP LOCKED` and a lease (`ingest.lease`), so replicas never poll the same source at
  the same time (ADR-0007).
* **Adaptive interval**: halves while a feed produces new items, grows by 50% while it is quiet,
  always between `min_interval` and `max_interval`.
* **Politeness**: honest `User-Agent` with `fetch.contact_url`; robots.txt (cached per host,
  RFC 9309: unreachable means disallow); per-domain rate limit shared across replicas via Redis and
  a per-domain concurrency cap; conditional requests (`ETag` / `If-Modified-Since`); retries only
  for timeouts, 429 and 5xx, with exponential backoff, jitter and `Retry-After`.
* **No duplicates**: recently seen entry ids are kept per source; every raw item carries a
  `Nats-Msg-Id`; the enricher upserts by canonical-URL and GUID keys.

## Add a source type (code change)

1. Create `crates/wireroom-sources/src/<type>.rs` with a struct implementing `wireroom_sources::Source`:
   * `kind()` returns `SourceKind::Poll` or `SourceKind::Stream`;
   * `poll()` uses the shared `FetchContext` (never your own HTTP client, so robots.txt and rate
     limits apply) and returns only new `RawItem`s, updating `SourceState`;
   * `stream()` (stream sources) pushes into the given channel until cancelled.
2. Read adapter-specific settings from `definition.options` (JSON), validated in the constructor.
3. Register a factory in `registry::builtin_factories()` under the new `type` name.
4. Add `wiremock` fixture tests (no live network in CI) and document the options here.

## Seed list

The repository ships 293 verified feeds (68 countries, 32 languages), grouped by country/region in
`config/sources/by_country/`, by topic in `config/sources/topics/`, and international
broadcasters in `config/sources/global_broadcasters.yaml`. Each was fetched and parsed with
`wireroom-admin sources check` before inclusion; feeds whose robots.txt disallows automated access,
which returned 403/404, or which were not valid feeds were left out.
