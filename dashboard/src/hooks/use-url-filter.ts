import { useCallback, useEffect, useState } from "react"

import {
  type Filter,
  cleanFilter,
  filterFromParams,
  filterToParams,
} from "@/lib/filter"

/** Dashboard-only URL parameters (not part of the API filter). */
export type ViewState = {
  /** Keep `bbox` in sync with the map viewport. */
  follow_map: boolean
  /** Enabled map layers; `null` = the layers marked `default_on`. */
  layers: string[] | null
}

function read(): { filter: Filter; view: ViewState } {
  const params = new URLSearchParams(window.location.search)
  return {
    filter: filterFromParams(params),
    view: {
      follow_map: params.get("follow_map") === "1",
      layers: params.has("layers")
        ? (params.get("layers") ?? "").split(",").filter(Boolean)
        : null,
    },
  }
}

/** Serializes filter + view state to a query string (shareable URL). */
export function toSearch(filter: Filter, view: ViewState): string {
  const params = filterToParams(filter)
  if (view.follow_map) params.set("follow_map", "1")
  if (view.layers !== null) params.set("layers", view.layers.join(","))
  const query = params.toString()
  return query ? `?${query}` : ""
}

/**
 * The current filter, stored in the page URL so every view is shareable and survives reloads.
 * Uses `replaceState` (filters change often; history entries would be noise) and follows
 * back/forward navigation.
 */
export function useUrlFilter() {
  const [state, setState] = useState(read)

  useEffect(() => {
    const onPop = () => setState(read())
    window.addEventListener("popstate", onPop)
    return () => window.removeEventListener("popstate", onPop)
  }, [])

  useEffect(() => {
    const search = toSearch(state.filter, state.view)
    if (search !== window.location.search) {
      window.history.replaceState(
        null,
        "",
        `${window.location.pathname}${search}`
      )
    }
  }, [state])

  const setFilter = useCallback((next: Filter | ((prev: Filter) => Filter)) => {
    setState((prev) => ({
      ...prev,
      filter: cleanFilter(
        typeof next === "function" ? next(prev.filter) : next
      ),
    }))
  }, [])

  const setView = useCallback((next: Partial<ViewState>) => {
    setState((prev) => ({ ...prev, view: { ...prev.view, ...next } }))
  }, [])

  return { filter: state.filter, view: state.view, setFilter, setView }
}
