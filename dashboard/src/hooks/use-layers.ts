import { useQueries, useQuery } from "@tanstack/react-query"
import { useEffect, useMemo, useState } from "react"

import { API_URL } from "@/lib/config"
import type { Item } from "@/lib/filter"
import { useSocket } from "@/hooks/use-socket"
import type { components } from "@/api/schema"

export type LayerDef = components["schemas"]["LayerBody"]
type LayersBody = components["schemas"]["LayersBody"]

/** A GeoJSON feature of a layer (properties as `/v1/layers/{id}` returns them). */
export type LayerFeature = {
  type: "Feature"
  id?: string
  geometry: { type: string; coordinates: unknown }
  properties: Record<string, unknown>
}

type LayerCollection = { type: "FeatureCollection"; features: LayerFeature[] }

type LiveEntry = { feature: LayerFeature | null; at: number }

/** Live entries are dropped after this long (layers refetch well within it). */
const LIVE_TTL_MS = 2 * 60 * 60 * 1000

/** An enabled layer with its current features. */
export type LayerView = {
  def: LayerDef
  features: LayerFeature[]
  loading: boolean
}

async function getJson<T>(path: string, signal?: AbortSignal): Promise<T> {
  const response = await fetch(`${API_URL}${path}`, {
    signal,
    headers: { accept: "application/json" },
  })
  if (!response.ok) throw new Error(`${path}: HTTP ${response.status}`)
  return (await response.json()) as T
}

/** Layer definitions from `/v1/layers` (rarely change; cached for the session). */
export function useLayerDefs() {
  return useQuery({
    queryKey: ["layers"],
    queryFn: ({ signal }) => getJson<LayersBody>("/v1/layers", signal),
    staleTime: 5 * 60_000,
  })
}

/** Ids shown when the URL does not say: the layers marked `default_on`. */
export function defaultLayerIds(defs: LayerDef[]): string[] {
  return defs.filter((d) => d.default_on).map((d) => d.id)
}

/** Whether an event item is still in effect (mirrors the server's `active_only`). */
function isActive(item: Item, now: number): boolean {
  const event = item.event
  if (!event || event.status !== "active") return false
  return !event.ends_at || Date.parse(event.ends_at) > now
}

/** The map feature for a live item, shaped like the `/v1/layers/{id}` features. */
export function itemToLayerFeature(item: Item): LayerFeature | null {
  if (!item.geo) return null
  const geometry = (item.event?.geometry as
    LayerFeature["geometry"] | undefined) ?? {
    type: "Point",
    coordinates: [item.geo.lon, item.geo.lat],
  }
  return {
    type: "Feature",
    id: item.id,
    geometry,
    properties: {
      id: item.id,
      title: item.title,
      summary: item.summary ?? null,
      source: item.source.id,
      published_at: item.published_at,
      url: item.url ?? null,
      country: item.region?.country ?? null,
      event_kind: item.event?.kind ?? null,
      severity: item.event?.severity ?? 0,
      event_status: item.event?.status ?? null,
      ends_at: item.event?.ends_at ?? null,
    },
  }
}

/**
 * Features of the enabled layers: fetched from `/v1/layers/{id}` (refetched at each layer's
 * `refresh_interval_s`), then kept current by a WebSocket subscription per layer
 * (`{"filter": {"layer": [id]}}`), so new and revised events appear without a refetch.
 */
export function useLayerViews(
  defs: LayerDef[],
  enabled: string[]
): LayerView[] {
  const socket = useSocket()
  const active = useMemo(
    () => defs.filter((d) => enabled.includes(d.id)),
    [defs, enabled]
  )
  const results = useQueries({
    queries: active.map((def) => ({
      queryKey: ["layer", def.id],
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        getJson<LayerCollection>(def.href, signal),
      refetchInterval: Math.max(30, def.refresh_interval_s) * 1000,
      placeholderData: (prev: LayerCollection | undefined) => prev,
    })),
  })

  // Live updates by layer id, then item id: the feature (or `null` once the event ended) and when
  // it arrived. Entries older than a layer's last REST refresh are already in that response.
  const [live, setLive] = useState<Record<string, Record<string, LiveEntry>>>(
    {}
  )
  const activeKey = active.map((d) => d.id).join(",")

  useEffect(() => {
    const ids = activeKey ? activeKey.split(",") : []
    for (const id of ids) socket.subscribe(`layer:${id}`, { layer: [id] })
    const off = socket.onItem(({ subs, item }) => {
      const hits = subs.filter((s) => s.startsWith("layer:"))
      if (hits.length === 0) return
      const feature = itemToLayerFeature(item)
      if (!feature) return
      const at = Date.now()
      setLive((prev) => {
        const next = { ...prev }
        for (const sub of hits) {
          const id = sub.slice("layer:".length)
          const def = active.find((d) => d.id === id)
          // A revision that ended the event removes it from an `active_only` layer.
          const ended = def?.active_only === true && !isActive(item, at)
          const kept = Object.fromEntries(
            Object.entries(next[id] ?? {}).filter(
              ([, e]) => at - e.at < LIVE_TTL_MS
            )
          )
          next[id] = {
            ...kept,
            [item.id]: { feature: ended ? null : feature, at },
          }
        }
        return next
      })
    })
    return () => {
      off()
      for (const id of ids) socket.unsubscribe(`layer:${id}`)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `activeKey` identifies `active`
  }, [socket, activeKey])

  return active.map((def, i) => {
    const result = results[i]
    const byId = new Map<string, LayerFeature>()
    for (const f of result?.data?.features ?? []) {
      byId.set(String(f.properties.id ?? f.id ?? ""), f)
    }
    const refreshed = result?.dataUpdatedAt ?? 0
    for (const [id, entry] of Object.entries(live[def.id] ?? {})) {
      if (entry.at <= refreshed) continue
      if (entry.feature) byId.set(id, entry.feature)
      else byId.delete(id)
    }
    return {
      def,
      features: [...byId.values()],
      loading: result?.isFetching ?? false,
    }
  })
}
