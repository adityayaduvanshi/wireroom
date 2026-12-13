import type { components } from "@/api/schema"

/** The API `Filter` (same JSON for REST bodies and WebSocket subscriptions). */
export type Filter = components["schemas"]["Filter"]
export type Item = components["schemas"]["Item"]

/** Filter fields that hold lists of strings (comma-separated in query strings). */
export const LIST_FIELDS = [
  "type",
  "category",
  "subcategory",
  "tags",
  "tags_all",
  "continent",
  "subregion",
  "country",
  "state",
  "city",
  "bloc",
  "scope",
  "lang",
  "source",
  "entity",
  "person",
  "org",
  "ticker",
  "exchange",
  "geo_precision",
  "event_kind",
  "layer",
  "exclude_category",
  "exclude_source",
  "exclude_country",
  "exclude_event_kind",
] as const satisfies readonly (keyof Filter)[]

export type ListField = (typeof LIST_FIELDS)[number]

const NUMBER_FIELDS = [
  "source_tier_max",
  "sentiment_min",
  "sentiment_max",
  "importance_min",
  "severity_min",
] as const satisfies readonly (keyof Filter)[]

const STRING_FIELDS = [
  "q",
  "from",
  "to",
  "cluster_id",
] as const satisfies readonly (keyof Filter)[]

const BOOL_FIELDS = [
  "has_image",
  "has_geo",
] as const satisfies readonly (keyof Filter)[]

/** Removes empty values so filters compare and serialize canonically. */
export function cleanFilter(filter: Filter): Filter {
  const out: Record<string, unknown> = {}
  for (const [key, value] of Object.entries(filter)) {
    if (value === null || value === undefined || value === "") continue
    if (Array.isArray(value) && value.length === 0) continue
    out[key] = value
  }
  return out as Filter
}

/** Serializes a filter as API query parameters (`country=IN,GB&from=24h`). */
export function filterToParams(filter: Filter): URLSearchParams {
  const params = new URLSearchParams()
  const f = cleanFilter(filter)
  for (const key of LIST_FIELDS) {
    const values = f[key]
    if (values?.length) params.set(key, values.join(","))
  }
  for (const key of [...STRING_FIELDS, ...NUMBER_FIELDS, ...BOOL_FIELDS]) {
    const value = f[key]
    if (value !== undefined && value !== null) params.set(key, String(value))
  }
  if (f.bbox?.length === 4)
    params.set("bbox", f.bbox.map((v) => round(v, 4)).join(","))
  if (f.near)
    params.set("near", `${f.near.lat},${f.near.lon},${f.near.radius_km}`)
  return params
}

/** Parses API-style query parameters back into a filter; unknown keys are ignored. */
export function filterFromParams(params: URLSearchParams): Filter {
  const f: Record<string, unknown> = {}
  for (const key of LIST_FIELDS) {
    const values = params
      .getAll(key)
      .flatMap((v) => v.split(","))
      .map((v) => v.trim())
      .filter(Boolean)
    if (values.length) f[key] = values
  }
  for (const key of STRING_FIELDS) {
    const value = params.get(key)
    if (value) f[key] = value
  }
  for (const key of NUMBER_FIELDS) {
    const value = params.get(key)
    if (value !== null && value !== "" && Number.isFinite(Number(value)))
      f[key] = Number(value)
  }
  for (const key of BOOL_FIELDS) {
    const value = params.get(key)
    if (value === "true" || value === "false") f[key] = value === "true"
  }
  const bbox = params.get("bbox")?.split(",").map(Number)
  if (bbox?.length === 4 && bbox.every(Number.isFinite)) f.bbox = bbox
  const near = params.get("near")?.split(",").map(Number)
  if (near?.length === 3 && near.every(Number.isFinite)) {
    f.near = { lat: near[0], lon: near[1], radius_km: near[2] }
  }
  return f as Filter
}

/** Toggles one value of a list field. */
export function toggleValue(
  filter: Filter,
  field: ListField,
  value: string
): Filter {
  const current = filter[field] ?? []
  const next = current.includes(value)
    ? current.filter((v) => v !== value)
    : [...current, value]
  return cleanFilter({ ...filter, [field]: next })
}

/** The filter used for live subscriptions: `q` is not supported live and time bounds are moot. */
export function liveFilter(filter: Filter): Filter {
  const rest = { ...filter }
  delete rest.q
  delete rest.from
  delete rest.to
  return cleanFilter(rest)
}

/**
 * The filter for the feed and the news map: aircraft positions (thousands of items updated every
 * few minutes) are left to the Flights layer unless the filter asks for event kinds or layers.
 */
export function feedFilter(filter: Filter): Filter {
  if (
    filter.event_kind?.length ||
    filter.layer?.length ||
    filter.exclude_event_kind?.length
  )
    return filter
  return { ...filter, exclude_event_kind: ["flight"] }
}

/** Stable key for caching and effect dependencies. */
export function filterKey(filter: Filter): string {
  return filterToParams(filter).toString()
}

/** Number of active constraints (for badges). */
export function activeCount(filter: Filter): number {
  return Object.keys(cleanFilter(filter)).length
}

function round(value: number, digits: number): number {
  const factor = 10 ** digits
  return Math.round(value * factor) / factor
}
