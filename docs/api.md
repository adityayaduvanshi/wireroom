# Wireroom API guide

Base URL in the local stack: `http://localhost:8080` (or `WIREROOM_GATEWAY_PORT`).
Interactive reference: **`/docs`** (Scalar). Machine-readable spec: **`/openapi.json`** (OpenAPI 3.1,
importable into Postman, Insomnia or code generators).

There is no authentication. Requests are rate limited per client IP (default 600/minute); every
`/v1` response carries `RateLimit-Limit`, `RateLimit-Remaining`, `RateLimit-Reset` and
`RateLimit-Policy`. Over the limit you get `429` with `Retry-After`.

## Endpoints

| Method | Path | Purpose |
|---|---|---|
| GET | `/v1/items` | Filter items (query parameters), newest first, cursor pagination |
| POST | `/v1/items/search` | Same, with a JSON body |
| GET | `/v1/items/{id}` | One item (`ETag` / `If-None-Match`) |
| GET | `/v1/facets` | Counts per field value for a filter |
| GET | `/v1/geo/items` | GeoJSON `FeatureCollection` for maps (`cluster_zoom` for server-side clustering) |
| GET | `/v1/taxonomy/categories` | IPTC Media Topic categories (+ custom), with aliases |
| GET | `/v1/taxonomy/regions` | Continents, UN M49 subregions, countries |
| GET | `/v1/taxonomy/blocs` | Blocs (EU, G20, ASEAN, ...) and members |
| GET | `/v1/languages` | ISO 639-1 languages |
| GET | `/v1/sources` | Configured sources with health |
| GET | `/v1/system/status` | Dependencies, pipeline counters, bus lag, search index, source health |
| GET | `/healthz`, `/readyz` | Liveness / readiness |

## The filter language

One filter grammar is used everywhere: `GET /v1/items` query parameters, the `filter` object of
`POST /v1/items/search`, and (from M3) WebSocket and SSE subscriptions.

* Values inside one field are **OR**-ed; different fields are **AND**-ed.
* List fields accept comma-separated values and/or repetition: `country=US,GB` ≡
  `country=US&country=GB`. In JSON, a list field accepts a string or an array.
* Codes are case-insensitive (`country=gb` works); category aliases resolve (`technology` →
  `science-technology`).
* Unknown parameters, unknown codes, too many values (50 per field, 200 total) or an overly long
  `q` (256 chars) return `400` with every problem listed.

| Field | Meaning | Example |
|---|---|---|
| `type` | Item type: `news`, `quote`, `crypto`, `forex`, `commodity`, `index`, `weather`, `social`, `event` | `type=news` |
| `category` | Category id or alias; matches the item's category **or** subcategory | `category=politics,technology` |
| `subcategory` | Subcategory id | `subcategory=election` |
| `tags` | Items with **any** of these tags | `tags=climate change,energy` |
| `tags_all` | Items with **all** of these tags | `tags_all=climate change,energy` |
| `continent` | `africa`, `americas`, `antarctica`, `asia`, `europe`, `oceania` | `continent=europe` |
| `subregion` | UN M49 subregion; a sub-region includes its intermediate regions | `subregion=latin-america-and-the-caribbean` |
| `country` | ISO 3166-1 alpha-2 | `country=IN,GB` |
| `state` | ISO 3166-2 subdivision | `state=US-CA` |
| `city` | City name, case-insensitive exact match | `city=London` |
| `bloc` | Items from any member country of these blocs | `bloc=EU,ASEAN` |
| `scope` | `local`, `national`, `international` | `scope=international` |
| `lang` | ISO 639-1 language of the item | `lang=en,de` |
| `source` | Source ids (see `/v1/sources`) | `source=bbc-world,dw-en` |
| `source_tier_max` | Only sources with reliability tier ≤ n (1 = best) | `source_tier_max=1` |
| `entity` | Any named entity: person, organization, place or ticker | `entity=NATO` |
| `person` | People mentioned | `person=Narendra Modi` |
| `org` | Organizations mentioned | `org=WHO` |
| `ticker` | Tickers mentioned, or the quote's own symbol | `ticker=AAPL,MSFT` |
| `exchange` | Exchange of market items | `exchange=XNAS` |
| `q` | Full text over title + summary (switches to the search engine) | `q=climate summit` |
| `sentiment_min` / `sentiment_max` | Sentiment bounds, −1..1 (items without sentiment are excluded) | `sentiment_max=-0.3` |
| `importance_min` | Minimum importance, 0..1 | `importance_min=0.6` |
| `cluster_id` | All items of one story cluster | `cluster_id=01JF...` |
| `from` | Published at or after: RFC 3339 or a duration ago | `from=24h`, `from=2026-12-01T00:00:00Z` |
| `to` | Published before (exclusive) | `to=2026-12-12T00:00:00Z` |
| `has_image` | Items with (`true`) or without (`false`) an image | `has_image=true` |
| `bbox` | Bounding box `min_lon,min_lat,max_lon,max_lat` (no antimeridian crossing) | `bbox=-10,35,30,60` |
| `near` | Radius search `lat,lon,radius_km` | `near=51.5,-0.12,50` |
| `has_geo` | Items with (`true`) or without (`false`) coordinates | `has_geo=true` |
| `geo_precision` | `exact`, `city`, `state`, `country` | `geo_precision=exact,city` |
| `event_kind` | `earthquake`, `wildfire`, `flood`, `cyclone`, `volcano`, `drought`, `severe-weather`, `flight`, `outage`, or a configured kind | `event_kind=earthquake` |
| `severity_min` | Minimum normalized event severity, 0..1 | `severity_min=0.7` |
| `exclude_category` | Drop these categories (category or subcategory) | `exclude_category=sport` |
| `exclude_source` | Drop these sources | `exclude_source=fox-news-world` |
| `exclude_country` | Drop these countries (items without a country are kept) | `exclude_country=US` |

Precision notes: time comparisons use millisecond precision; `bbox` edges are inclusive. The
in-memory matcher, the Postgres compiler and the Meilisearch compiler implement identical semantics,
verified by a property test over random items and filters
(`crates/wireroom-e2e/tests/filter_consistency.rs`). The one engine-dependent field is `q`:
with the search engine it is relevance search (tokenization, prefixes, typo tolerance); in the
Postgres fallback every whitespace-separated term must appear (case-insensitively).

Not yet available: `layer` (shorthand for a map layer's filter) arrives with map layers in M4b.

## Paging and sorting

* `limit`: 1..100, default 20.
* `sort`: `-published_at` (default), `-importance`, or `relevance` (requires `q`; the default when
  `q` is present).
* `meta.next_cursor`: pass it back as `cursor` to get the next page. Cursors are signed and bound to
  the exact filter and sort; reusing one with a different filter returns `400`.
* `meta.engine`: `postgres` for structured filters, `search` for full-text queries. If the search
  engine is down, full-text queries fall back to Postgres (`engine: postgres`).

```json
{
  "data": [ { "id": "01M9...", "item_type": "news", "title": "...", "region": { "country": "IN" } } ],
  "meta": { "next_cursor": "eyJzIjoiLXB1...", "count": 20, "sort": "-published_at", "engine": "postgres" }
}
```

## Examples

### curl

```bash
# English or German tech news from Europe in the last 24 hours
curl 'http://localhost:8080/v1/items?continent=europe&category=technology&lang=en,de&from=24h'

# Indian politics, most important first
curl 'http://localhost:8080/v1/items?country=IN&category=politics&sort=-importance&limit=10'

# Full-text search in the EU, excluding sport
curl 'http://localhost:8080/v1/items?q=energy%20prices&bloc=EU&exclude_category=sport'

# Same as a JSON body
curl -X POST http://localhost:8080/v1/items/search -H 'content-type: application/json' \
  -d '{"filter":{"q":"energy prices","bloc":"EU","exclude_category":["sport"]},"limit":20}'

# Next page
curl 'http://localhost:8080/v1/items?country=IN&category=politics&cursor=<meta.next_cursor>'

# Counts per country and language for climate stories this week
curl 'http://localhost:8080/v1/facets?q=climate&from=7d&fields=country,lang'

# GeoJSON within 300 km of Delhi, clustered for zoom 5
curl 'http://localhost:8080/v1/geo/items?near=28.61,77.21,300&cluster_zoom=5'
```

### JavaScript

```js
const base = "http://localhost:8080";

async function* items(filter, limit = 50) {
  let cursor;
  do {
    const res = await fetch(`${base}/v1/items/search`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ filter, limit, cursor }),
    });
    if (!res.ok) throw new Error((await res.json()).detail); // problem+json
    const page = await res.json();
    yield* page.data;
    cursor = page.meta.next_cursor;
  } while (cursor);
}

for await (const item of items({ country: ["IN"], category: ["politics"], from: "24h" })) {
  console.log(item.published_at, item.source.name, item.title);
}
```

### Postman

Import `http://localhost:8080/openapi.json` (File → Import → Link). Every endpoint and filter
parameter appears with descriptions and examples.

## Errors

Errors are RFC 9457 `application/problem+json`, with a stable `type`, the `request_id` (also in
the `x-request-id` response header) and, for invalid filters, an `errors` list:

```json
{
  "type": "https://wireroom.invalid/problems/invalid-filter",
  "title": "Invalid filter",
  "status": 400,
  "detail": "one or more filter fields are invalid; see `errors`",
  "instance": "/v1/items",
  "request_id": "01M9P4MZH4R08J1B6NT6AH90S5",
  "errors": [
    { "field": "country", "problem": "unknown country `XX`" },
    { "field": "colour", "problem": "unknown parameter" }
  ]
}
```

| `type` suffix | Status | When |
|---|---|---|
| `invalid-filter` | 400 | One or more filter fields are invalid (`errors` lists them) |
| `bad-request` | 400 | Bad `limit`, `sort`, `cursor`, body or facet name |
| `not-found` | 404 | Unknown item or route |
| `rate-limited` | 429 | Per-IP budget used; see `Retry-After` |
| `unavailable` | 503 | A dependency (e.g. the search engine) is down |
| `internal` | 500 | Unexpected error; quote the `request_id` |

## Caching

* `GET /v1/items/{id}`: `ETag` (`If-None-Match` → `304`), `Cache-Control: no-cache`.
* Taxonomy and languages: `ETag`, `Cache-Control: public, max-age=3600`.
* Lists and facets are not cacheable; they change continuously.
