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
| GET | `/v1/system/storage` | Database size, quota and storage pressure, retention per data type, last clean-up (read-only; changed on the `/admin` page, ADR-0017) |
| GET | `/v1/trending` | Stories (clusters) gaining coverage fastest for a filter; `window=6h…7d` |
| GET | `/v1/clusters/{id}` | One story and its items across outlets |
| GET | `/v1/layers` | World-event map layers from `config/layers.yaml` (filter + style hints) |
| GET | `/v1/layers/{id}` | One layer as GeoJSON, highest severity first; `bbox`, `from`, `to`, `limit` |
| GET | `/v1/quotes` | Latest quote per symbol; `symbols=AAPL,BTCUSDT`, `type=crypto,forex` |
| GET | `/v1/quotes/{symbol}/history` | OHLC candles; `interval=1m\|5m\|1h\|1d`, `from`, `to` |
| GET | `/v1/markets` | Exchanges, trading hours, current session state and next change |
| GET | `/v1/ws` | WebSocket: live items for any number of filters, `system` channel, catch-up |
| GET | `/v1/stream` | Server-Sent Events: live items for one filter (query parameters), `Last-Event-ID` resume |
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
| `exclude_event_kind` | Drop these event kinds (items that are not events are kept) | `exclude_event_kind=flight` |
| `layer` | Items of any of these map layers (each expands to the layer's filter; see below) | `layer=earthquakes,cyclones` |

Precision notes: time comparisons use millisecond precision; `bbox` edges are inclusive. The
in-memory matcher, the Postgres compiler and the Meilisearch compiler implement identical semantics,
verified by a property test over random items and filters
(`crates/wireroom-e2e/tests/filter_consistency.rs`). The one engine-dependent field is `q`:
with the search engine it is relevance search (tokenization, prefixes, typo tolerance); in the
Postgres fallback and in live subscriptions every whitespace-separated term must appear
(case-insensitively) at the start of a word: `ai` finds "AI chips", not "said". Terms in scripts
without spaces between words match anywhere.

Not yet available: `layer` (shorthand for a map layer's filter) arrives with map layers in M4b.

## World-event layers

Events (earthquakes, cyclones, wildfires, floods, volcanoes, droughts, severe-weather warnings,
flights) are items of `type=event` with an `event` object: `kind`, normalized `severity` (0..1),
`native_severity` (e.g. magnitude, alert level), `status`, `starts_at`, `ends_at` and an optional
`geometry` footprint (a storm track or a fire cell). `GET /v1/layers` lists the map layers defined
in `config/layers.yaml`; each has a filter, style hints (`color`, `severity_colors`, `radius`) and a
`href`:

```bash
curl "http://localhost:8080/v1/layers"
curl "http://localhost:8080/v1/layers/earthquakes?bbox=120,20,150,46"   # GeoJSON
curl "http://localhost:8080/v1/items?layer=earthquakes,cyclones&severity_min=0.5"
```

`/v1/layers/{id}` returns features whose footprint (else point) intersects `bbox`, highest severity
first. Layers with `active_only` show events still in effect (status `active`, not past `ends_at`)
whatever their age unless `from` is given; other layers default to their `window`. The `layer`
filter field works in every filter (REST, WebSocket, SSE); several layers match items of any of
them. Live layer updates: subscribe with `{"op":"subscribe","id":"quakes","filter":{"layer":["earthquakes"]}}`;
a revised event (new magnitude, new position) arrives again with the same `id`.

## Markets

Market data is served as **quotes**, not items: `/v1/items` never returns them. Sources: crypto
tickers from Binance and Coinbase (public WebSocket feeds), ECB euro reference rates (daily), and
US stocks / ETFs from Finnhub (free key, `WIREROOM_FINNHUB_API_KEY`) with Alpha Vantage as
fallback. Indices and commodities are followed through ETFs that track them (`SPY`, `GLD`, ...,
named as such). Yahoo Finance and Stooq are not used: their robots.txt disallows automated access.

```bash
curl "http://localhost:8080/v1/quotes?symbols=BTCUSDT,EURUSD"
curl "http://localhost:8080/v1/quotes/BTCUSDT/history?interval=5m&from=24h"
curl "http://localhost:8080/v1/markets"
```

A quote: `{ "kind": "crypto", "symbol": "BTCUSDT", "price": 45632.05, "change": 632.05,
"change_pct": 1.4, "volume": 1234.5, "exchange": "CRYPTO", "market_state": "continuous",
"name": "Bitcoin / Tether", "ts": "...", "source": "binance-spot", "provider": "binance" }`.
`change` is against the previous close (stocks), the 24-hour open (crypto) or the previous
publication (ECB). History candles (`t`, `o`, `h`, `l`, `c`, `v`, `n` observations) come from
TimescaleDB continuous aggregates and include the current, not yet materialized bucket; raw
observations are kept 30 days, candles indefinitely. `market_state` and `/v1/markets` come from
the calendar in `config/markets.yaml` (sessions, holidays and early closes in local time).

**Live quotes** use the same WebSocket: a subscription whose filter names a market `type`
(`quote`, `crypto`, `forex`, `index`, `commodity`) or a `ticker` receives `update` frames, at
most one per symbol per `quote_coalesce` (250 ms; the latest price wins). Other filter fields
quotes do not have (country, category, ...) make a subscription news-only.

```json
{ "op": "subscribe", "id": "crypto", "filter": { "type": ["crypto"] } }
{ "v": 1, "op": "update", "sub": ["crypto"], "data": { /* Quote */ } }
```

## Stories and trending

Items covering the same story across outlets share a `cluster_id` (see `docs/enrichment.md`).

```bash
# What is trending in Europe today, and in Indian politics this week
curl -s 'http://localhost:8080/v1/trending?continent=europe&window=24h&limit=5'
curl -s 'http://localhost:8080/v1/trending?country=IN&category=politics&window=7d'
# One story with all its items; or filter anything by it
curl -s 'http://localhost:8080/v1/clusters/01M9...'
curl -s 'http://localhost:8080/v1/items?cluster_id=01M9...'
```

Each trending entry has the story (`item_count`, `source_count`, lead title, dominant category and
country), its activity in the window (`items`, `recent`, `sources`), a `score` and the `lead` item.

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

## Real-time: WebSocket `/v1/ws`

Connect to `ws://<host>/v1/ws` (optional `?client=<name>` label for logs/metrics). Frames are JSON
text messages carrying `"v": 1`. The server greets with `hello` (your limits and the available
channels).

Client → server:

```json
{ "op": "subscribe",   "id": "eu-tech", "filter": { "continent": ["europe"], "category": ["science-technology"], "importance_min": 0.5 } }
{ "op": "subscribe",   "id": "gb", "filter": { "country": ["GB"] }, "since": "01M9P7ENB9XSAYEKVRWFAX5ZY1" }
{ "op": "subscribe",   "id": "health", "channel": "system" }
{ "op": "unsubscribe", "id": "eu-tech" }
{ "op": "list" }
{ "op": "ping", "ts": 1765560000 }
```

Server → client:

```json
{ "v": 1, "op": "hello", "connection": "17", "limits": { "max_subscriptions": 20, "max_message_bytes": 65536, "messages_per_second": 20, "catchup_limit": 1000 }, "channels": ["system"] }
{ "v": 1, "op": "subscribed", "id": "eu-tech" }
{ "v": 1, "op": "item", "sub": ["eu-tech", "gb"], "data": { /* Item, same JSON as REST */ } }
{ "v": 1, "op": "update", "sub": ["crypto"], "data": { /* Quote (see Markets) */ } }
{ "v": 1, "op": "caught_up", "id": "gb", "count": 42, "truncated": false, "live_buffered": 3 }
{ "v": 1, "op": "lag", "dropped": 120 }
{ "v": 1, "op": "system", "data": { "status": "ok", "checks": [...], "items_total": 15210, "items_last_hour": 812, "outbox_unpublished": 0 } }
{ "v": 1, "op": "error", "id": "eu-tech", "problem": { /* problem+json */ } }
{ "v": 1, "op": "pong", "ts": 1765560000 }
{ "v": 1, "op": "reconnect", "after_ms": 2000 }
```

* **Filters** are the same `Filter` JSON as `POST /v1/items/search`, validated the same way
  (an invalid filter yields an `error` frame with `invalid-filter` problem details). `q` matches
  items whose title or summary has every term at the start of a word (no typo tolerance: that is
  the search engine behind `GET /v1/items`). An item matching several of your subscriptions arrives **once**,
  with all their ids in `sub`.
* **Catch-up**: `since` is the id of the last item you received. The server replays matching items
  with a larger id from the database (oldest first, at most `catchup_limit`, at most
  `catchup_max_age` old; `truncated: true` means there were more), sends `caught_up`, then
  continues live. Live items that arrive during the replay are held back and merged, so there are
  no gaps and no duplicates at the boundary; items with an id at or below `since` are never sent.
  Reconnect with the id of the last item you received.
* **Backpressure**: each connection has a bounded queue (`send_queue`). If you read too slowly the
  oldest queued messages are dropped and you get `lag` with the count (policy `drop_oldest`), or
  the connection is closed with code 1013 (policy `disconnect`); reconnect with `since`.
* **Limits** (per client IP and connection, configurable under `gateway.realtime`): concurrent
  connections, subscriptions per connection (filters + channels), message size, messages per
  second. The server pings every `ping_interval` and closes connections silent for `idle_timeout`.
* **Channels**: `system` (pipeline health every `system_interval`). `briefs` and `signals` arrive
  with milestone M5b; `translate_to` with M6.
* **Deploys**: on shutdown each connection gets `reconnect` (with jittered `after_ms`) and close
  code 1012; reconnect to any replica — replicas share nothing.

```js
let last = localStorage.getItem("last-item-id");
const ws = new WebSocket("ws://localhost:8080/v1/ws?client=my-app");
ws.onopen = () =>
  ws.send(JSON.stringify({ op: "subscribe", id: "gb", filter: { country: ["GB"] }, ...(last && { since: last }) }));
ws.onmessage = (e) => {
  const msg = JSON.parse(e.data);
  if (msg.op === "item") {
    last = msg.data.id;
    localStorage.setItem("last-item-id", last);
    console.log(msg.sub, msg.data.title);
  }
};
```

## Real-time: Server-Sent Events `/v1/stream`

One-way, one filter, given as the same query parameters as `GET /v1/items` (without `sort`, `limit`,
`cursor`). Each item is an `item` event whose `id` is the item id, so browsers resume
automatically with `Last-Event-ID` (or pass `?since=<id>`). Other events: `caught_up`, `lag`,
`reconnect`, and `update` (quotes, for filters naming a market type or ticker); keep-alive
comments every `sse_keepalive`.

```bash
curl -N "http://localhost:8080/v1/stream?country=IN&category=politics"
```

```js
const es = new EventSource("http://localhost:8080/v1/stream?continent=europe&importance_min=0.6");
es.addEventListener("item", (e) => console.log(JSON.parse(e.data).title));
```

## Caching

* `GET /v1/items/{id}`: `ETag` (`If-None-Match` → `304`), `Cache-Control: no-cache`.
* Taxonomy and languages: `ETag`, `Cache-Control: public, max-age=3600`.
* Lists and facets are not cacheable; they change continuously.
