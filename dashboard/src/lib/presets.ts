import type { Filter } from "@/lib/filter"

/** `[minLon, minLat, maxLon, maxLat]` */
export type Bounds = [number, number, number, number]

export type RegionPreset = {
  id: string
  label: string
  bounds: Bounds
  apply: (filter: Filter) => Filter
}

function region(continent: string[] = [], subregion: string[] = []) {
  return (filter: Filter): Filter => ({
    ...filter,
    continent,
    subregion,
    country: [],
    bbox: null,
  })
}

/** Region presets of the top bar: set the region filter and move the map. */
export const REGION_PRESETS: RegionPreset[] = [
  {
    id: "global",
    label: "Global",
    bounds: [-170, -58, 190, 78],
    apply: region(),
  },
  {
    id: "americas",
    label: "Americas",
    bounds: [-170, -56, -30, 72],
    apply: region(["americas"]),
  },
  {
    id: "europe",
    label: "Europe",
    bounds: [-25, 34, 45, 71],
    apply: region(["europe"]),
  },
  {
    id: "mena",
    label: "MENA",
    bounds: [-18, 12, 63, 42],
    apply: region([], ["western-asia", "northern-africa"]),
  },
  {
    id: "africa",
    label: "Africa",
    bounds: [-20, -36, 52, 38],
    apply: region(["africa"]),
  },
  {
    id: "asia",
    label: "Asia",
    bounds: [25, -11, 150, 56],
    apply: region(["asia"]),
  },
  {
    id: "oceania",
    label: "Oceania",
    bounds: [110, -50, 180, 0],
    apply: region(["oceania"]),
  },
  {
    id: "latam",
    label: "Latin America",
    bounds: [-118, -56, -34, 33],
    apply: region([], ["latin-america-and-the-caribbean"]),
  },
]

/** Which preset (if any) the filter currently corresponds to. */
export function activePreset(filter: Filter): string | null {
  const continent = filter.continent ?? []
  const subregion = filter.subregion ?? []
  for (const preset of REGION_PRESETS) {
    const applied = preset.apply({})
    if (
      sameSet(applied.continent ?? [], continent) &&
      sameSet(applied.subregion ?? [], subregion) &&
      (filter.country ?? []).length === 0
    ) {
      return preset.id
    }
  }
  return null
}

/** Time window chips: the API's relative `from` values. */
export const TIME_WINDOWS = ["1h", "6h", "24h", "48h", "7d"] as const

function sameSet(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((v) => b.includes(v))
}
