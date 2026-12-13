# ADR-0015: World events as items, event columns on `items`, robots.txt pacing

Status: accepted

## Context

M4b adds world-event layers (earthquakes, disasters, natural events, fires, weather warnings,
flights). The spec models them as `ItemType::Event` items with `EventData` and PostGIS geometry,
served per layer from `config/layers.yaml`. Event sources revise events in place (magnitude, alert
level, position), some expose very large point sets (fires, aircraft), and some sites restrict
automated access in their robots.txt beyond allow/disallow.

## Decision

* **Events are ordinary items.** They go through the same bus, enricher, outbox, search index and
  real-time fan-out, so the filter grammar, WebSocket subscriptions and SSE work for them unchanged.
  The enricher keeps source coordinates (`geo_precision: exact`), takes the country from the source
  or by reverse geocoding (nearest gazetteer city within 300 km; open ocean stays without country),
  ranks importance by severity, and skips sentiment and story clustering for events.
* **Event columns on `items`, not a separate `events` table** (migration 0007): `event_kind`,
  `severity`, `event_status`, `event_ends_at` and `footprint geography` (track or area; GiST index).
  Layer queries stay a single indexed scan of one table and reuse the SQL filter compiler; a
  separate table would duplicate the hypertable's lifecycle (retention, partitioning) for no gain.
* **Revisions are new versions of the same item.** An event's identity includes its revision time,
  so a revision passes the ingest seen-set and the bus duplicate window, and the enricher's upsert
  updates the stored item (same id). Events are deduplicated by source id only (their links are
  often shared area or catalogue pages).
* **Large point sets are reduced at the source.** FIRMS detections are gridded into 0.25° cells per
  day (one item per burning cell, the cell square as footprint); OpenSky keeps a stable hash sample
  of airborne aircraft (emergency squawks always kept), each aircraft one item updated in place and
  active for 30 minutes after its last contact.
* **robots.txt pacing is honoured.** Besides allow/disallow, the fetcher honours `Crawl-delay`,
  `Request-rate` (minimum spacing per origin) and `Visit-time` (UTC window). A poll outside the
  window is postponed until it opens and is not counted as a failure. gdacs.org asks for 04:00-06:45
  UTC and one request a minute, so GDACS alerts refresh once a day.
* **Sources not used:** api.weather.gov (US NWS) disallows all agents in robots.txt; US warnings
  are deferred until a permitted feed is found. MeteoAlarm (CC BY 4.0) covers Europe.
* **Missing credentials skip a source instead of failing startup** (`nasa_firms` without a MAP_KEY).

## Consequences

* `layer=<id>` works everywhere a filter is accepted; several layers are OR-ed. Layers cannot nest.
* MeteoAlarm warnings have no polygons in the Atom feeds; they are placed by area name (state or
  city precision). Polygons on the map come from FIRMS cells; tracks from EONET.
* Flight and fire items accumulate until the retention job (M8) prunes ended events.
