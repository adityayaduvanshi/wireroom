import createClient from "openapi-fetch"

import type { components, paths } from "@/api/schema"
import { API_URL } from "@/lib/config"
import { type Filter, filterToParams } from "@/lib/filter"

/** Typed REST client generated from `/openapi.json`. */
export const api = createClient<paths>({
  baseUrl: API_URL || window.location.origin,
  // Resolve `fetch` per call (not at import time) so wrappers and test doubles apply.
  fetch: (request) => globalThis.fetch(request),
})

export type Problem = components["schemas"]["Problem"]
export type ItemsPage = components["schemas"]["ItemsPage"]
export type FacetsResponse = components["schemas"]["FacetsResponse"]
export type SystemStatus = components["schemas"]["SystemStatus"]
export type SourceView = components["schemas"]["SourceView"]
export type Category = components["schemas"]["Category"]
export type Country = components["schemas"]["Country"]
export type Continent = components["schemas"]["Continent"]
export type Bloc = components["schemas"]["Bloc"]
export type Language = components["schemas"]["Language"]

/** An API error carrying its problem+json body. */
export class ApiError extends Error {
  readonly problem: Problem | undefined
  readonly status: number

  constructor(status: number, problem: Problem | undefined) {
    super(problem?.detail ?? problem?.title ?? `HTTP ${status}`)
    this.status = status
    this.problem = problem
  }
}

/**
 * GET with a filter encoded exactly like the public query string. Filter params are free-form
 * strings here (lists are comma-joined), so this goes through `fetch` with the typed result.
 */
export async function getWithFilter<T>(
  path: string,
  filter: Filter,
  extra: Record<string, string | number | undefined> = {},
  signal?: AbortSignal
): Promise<T> {
  const params = filterToParams(filter)
  for (const [key, value] of Object.entries(extra)) {
    if (value !== undefined) params.set(key, String(value))
  }
  const query = params.toString()
  const url = `${API_URL}${path}${query ? `?${query}` : ""}`
  const response = await fetch(url, {
    signal,
    headers: { accept: "application/json" },
  })
  const body: unknown = await response.json().catch(() => undefined)
  if (!response.ok)
    throw new ApiError(response.status, body as Problem | undefined)
  return body as T
}

/** Unwraps an `openapi-fetch` result. */
export function unwrap<T>(result: {
  data?: T
  error?: unknown
  response: Response
}): T {
  if (result.data === undefined) {
    throw new ApiError(
      result.response.status,
      result.error as Problem | undefined
    )
  }
  return result.data
}

/** GeoJSON returned by `/v1/geo/items`. */
export type ItemFeature = {
  type: "Feature"
  geometry: { type: "Point"; coordinates: [number, number] }
  properties: Record<string, unknown> & {
    id?: string
    title?: string
    point_count?: number
  }
}

export type ItemFeatureCollection = {
  type: "FeatureCollection"
  features: ItemFeature[]
  meta?: { count: number; clustered: boolean }
}
