import "maplibre-gl/dist/maplibre-gl.css"

import { useQuery } from "@tanstack/react-query"
import {
  type GeoJSONSource,
  type MapLayerMouseEvent,
  Map as MapLibreMap,
  Marker,
  NavigationControl,
  Popup,
  setWorkerUrl,
} from "maplibre-gl"
// MapLibre 6 parses tiles in an ES-module worker; let Vite bundle it and hand MapLibre its URL.
import maplibreWorkerUrl from "maplibre-gl/dist/maplibre-gl-worker.mjs?worker&url"
import { useEffect, useMemo, useRef, useState } from "react"

import {
  type ItemFeature,
  type ItemFeatureCollection,
  getWithFilter,
} from "@/api/client"
import { Badge } from "@/components/ui/badge"
import type { FeedEntry } from "@/hooks/use-live-feed"
import { MAP_STYLE_URL } from "@/lib/config"
import { type Filter, type Item, filterKey } from "@/lib/filter"
import { formatCount, timeAgo } from "@/lib/format"
import type { Bounds } from "@/lib/presets"

setWorkerUrl(maplibreWorkerUrl)

const SOURCE = "items"
const MAX_POINTS = 5000
const PULSE_MS = 4000
const MAX_PULSES = 60

type NewsMapProps = {
  filter: Filter
  followMap: boolean
  onViewport: (bbox: Bounds) => void
  onSelect: (id: string) => void
  /** Fly to these bounds when the value changes. */
  focus: { bounds: Bounds; nonce: number } | null
  live: FeedEntry[]
}

function toFeature(item: Item): ItemFeature | null {
  if (!item.geo) return null
  return {
    type: "Feature",
    geometry: { type: "Point", coordinates: [item.geo.lon, item.geo.lat] },
    properties: {
      id: item.id,
      title: item.title,
      source: item.source.id,
      published_at: item.published_at,
      category: item.category ?? null,
      country: item.region?.country ?? null,
      url: item.url ?? null,
      importance: item.importance,
    },
  }
}

/** World map of the current filter's items, clustered on the GPU by MapLibre. */
export function NewsMap({
  filter,
  followMap,
  onViewport,
  onSelect,
  focus,
  live,
}: NewsMapProps) {
  const container = useRef<HTMLDivElement>(null)
  const mapRef = useRef<MapLibreMap | null>(null)
  const [ready, setReady] = useState(false)
  const pulses = useRef(new Map<string, Marker>())
  const onSelectRef = useRef(onSelect)
  const onViewportRef = useRef(onViewport)
  const followRef = useRef(followMap)
  useEffect(() => {
    onSelectRef.current = onSelect
    onViewportRef.current = onViewport
    followRef.current = followMap
  })

  // With "filter to map view" the map shows the whole filter (it defines the viewport itself).
  const mapFilter = useMemo(
    () => ({ ...filter, bbox: followMap ? null : filter.bbox }),
    [filter, followMap]
  )
  const geo = useQuery({
    queryKey: ["geo", filterKey(mapFilter)],
    queryFn: ({ signal }) =>
      getWithFilter<ItemFeatureCollection>(
        "/v1/geo/items",
        mapFilter,
        { limit: MAX_POINTS },
        signal
      ),
    placeholderData: (prev) => prev,
  })

  const features = useMemo(() => {
    const byId = new Map<string, ItemFeature>()
    for (const entry of live) {
      const f = toFeature(entry.item)
      if (f) byId.set(entry.item.id, f)
    }
    for (const f of geo.data?.features ?? []) {
      const id = String(f.properties.id ?? "")
      if (!byId.has(id)) byId.set(id, f)
    }
    return [...byId.values()]
  }, [geo.data, live])

  // Create the map once.
  useEffect(() => {
    if (!container.current) return
    const map = new MapLibreMap({
      container: container.current,
      style: MAP_STYLE_URL,
      center: [15, 25],
      zoom: 1.4,
      attributionControl: { compact: true },
    })
    mapRef.current = map
    map.addControl(new NavigationControl({ showCompass: false }), "top-right")
    map.on("load", () => {
      map.addSource(SOURCE, {
        type: "geojson",
        data: { type: "FeatureCollection", features: [] },
        cluster: true,
        clusterRadius: 45,
        clusterMaxZoom: 9,
      })
      map.addLayer({
        id: "clusters",
        type: "circle",
        source: SOURCE,
        filter: ["has", "point_count"],
        paint: {
          "circle-color": [
            "step",
            ["get", "point_count"],
            "#38bdf8",
            50,
            "#818cf8",
            250,
            "#f472b6",
          ],
          "circle-opacity": 0.85,
          "circle-radius": [
            "step",
            ["get", "point_count"],
            14,
            50,
            20,
            250,
            28,
          ],
          "circle-stroke-width": 2,
          "circle-stroke-color": "rgba(15,23,42,0.6)",
        },
      })
      map.addLayer({
        id: "cluster-count",
        type: "symbol",
        source: SOURCE,
        filter: ["has", "point_count"],
        layout: {
          "text-field": ["get", "point_count_abbreviated"],
          "text-font": ["Noto Sans Regular"],
          "text-size": 12,
        },
        paint: { "text-color": "#0f172a" },
      })
      map.addLayer({
        id: "item-points",
        type: "circle",
        source: SOURCE,
        filter: ["!", ["has", "point_count"]],
        paint: {
          "circle-color": [
            "interpolate",
            ["linear"],
            ["coalesce", ["get", "importance"], 0],
            0,
            "#94a3b8",
            0.5,
            "#38bdf8",
            1,
            "#facc15",
          ],
          "circle-radius": 6,
          "circle-stroke-width": 1.5,
          "circle-stroke-color": "#0f172a",
        },
      })
      map.on("click", "clusters", (event: MapLayerMouseEvent) => {
        const feature = event.features?.[0]
        const clusterId = feature?.properties?.cluster_id as number | undefined
        if (feature === undefined || clusterId === undefined) return
        const source = map.getSource(SOURCE) as GeoJSONSource
        void source.getClusterExpansionZoom(clusterId).then((zoom) => {
          const [lon, lat] = (
            feature.geometry as unknown as { coordinates: [number, number] }
          ).coordinates
          map.easeTo({ center: [lon, lat], zoom })
        })
      })
      map.on("click", "item-points", (event: MapLayerMouseEvent) => {
        const feature = event.features?.[0]
        if (!feature) return
        const [lon, lat] = (
          feature.geometry as unknown as { coordinates: [number, number] }
        ).coordinates
        new Popup({ maxWidth: "320px", closeButton: true })
          .setLngLat([lon, lat])
          .setDOMContent(
            popupContent(feature.properties ?? {}, (id) =>
              onSelectRef.current(id)
            )
          )
          .addTo(map)
      })
      for (const layer of ["clusters", "item-points"]) {
        map.on(
          "mouseenter",
          layer,
          () => (map.getCanvas().style.cursor = "pointer")
        )
        map.on("mouseleave", layer, () => (map.getCanvas().style.cursor = ""))
      }
      map.on("moveend", () => {
        if (!followRef.current) return
        const b = map.getBounds()
        onViewportRef.current([
          Math.max(-180, b.getWest()),
          Math.max(-90, b.getSouth()),
          Math.min(180, b.getEast()),
          Math.min(90, b.getNorth()),
        ])
      })
      setReady(true)
    })
    const markers = pulses.current
    return () => {
      for (const marker of markers.values()) marker.remove()
      markers.clear()
      map.remove()
      mapRef.current = null
    }
  }, [])

  useEffect(() => {
    const source = mapRef.current?.getSource(SOURCE) as
      GeoJSONSource | undefined
    source?.setData({ type: "FeatureCollection", features })
  }, [features, ready])

  // Emit the viewport immediately when "filter to map view" is switched on.
  useEffect(() => {
    const map = mapRef.current
    if (!followMap || !map || !ready) return
    map.fire("moveend")
  }, [followMap, ready])

  useEffect(() => {
    if (!focus || !mapRef.current) return
    const [w, s, e, n] = focus.bounds
    mapRef.current.fitBounds(
      [
        [w, s],
        [e, n],
      ],
      { padding: 24, duration: 900 }
    )
  }, [focus])

  // Pulse newly arrived live items.
  useEffect(() => {
    const map = mapRef.current
    if (!map || !ready) return
    const now = Date.now()
    for (const entry of live) {
      if (
        !entry.live ||
        now - entry.receivedAt > PULSE_MS ||
        pulses.current.has(entry.item.id)
      )
        continue
      if (pulses.current.size >= MAX_PULSES || !entry.item.geo) continue
      const el = document.createElement("div")
      el.className = "wireroom-pulse"
      const marker = new Marker({ element: el })
        .setLngLat([entry.item.geo.lon, entry.item.geo.lat])
        .addTo(map)
      const id = entry.item.id
      pulses.current.set(id, marker)
      window.setTimeout(() => {
        marker.remove()
        pulses.current.delete(id)
      }, PULSE_MS)
    }
  }, [live, ready])

  return (
    <div className="relative size-full">
      <div
        ref={container}
        className="size-full"
        data-testid="news-map"
        data-features={features.length}
      />
      <div className="pointer-events-none absolute top-3 left-3 flex gap-2">
        <Badge variant="secondary">
          {geo.isFetching
            ? "Loading…"
            : `${formatCount(features.length)} on map`}
        </Badge>
        {geo.data && features.length >= MAX_POINTS && (
          <Badge variant="outline">newest {MAX_POINTS}</Badge>
        )}
      </div>
    </div>
  )
}

function popupContent(
  props: Record<string, unknown>,
  onSelect: (id: string) => void
): HTMLElement {
  const root = document.createElement("div")
  root.className = "flex flex-col gap-1 text-sm"
  const title = document.createElement("div")
  title.className = "font-medium leading-snug"
  title.textContent = String(props.title ?? "")
  const meta = document.createElement("div")
  meta.className = "text-xs text-muted-foreground"
  meta.textContent = [
    props.source,
    props.category,
    props.country,
    timeAgo(props.published_at as string),
  ]
    .filter(Boolean)
    .join(" · ")
  root.append(title, meta)
  const actions = document.createElement("div")
  actions.className = "flex gap-3 pt-1 text-xs"
  if (typeof props.url === "string" && /^https?:\/\//.test(props.url)) {
    const link = document.createElement("a")
    link.href = props.url
    link.target = "_blank"
    link.rel = "noopener noreferrer"
    link.textContent = "Open article ↗"
    link.className = "underline"
    actions.append(link)
  }
  const details = document.createElement("button")
  details.type = "button"
  details.textContent = "Details"
  details.className = "underline"
  details.onclick = () => onSelect(String(props.id))
  actions.append(details)
  root.append(actions)
  return root
}
