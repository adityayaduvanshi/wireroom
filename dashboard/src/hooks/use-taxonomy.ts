import { useQueries, useQuery } from "@tanstack/react-query"
import { useMemo } from "react"

import { type FacetsResponse, api, getWithFilter, unwrap } from "@/api/client"
import { type Filter, type ListField, filterKey } from "@/lib/filter"

const forever = {
  staleTime: Number.POSITIVE_INFINITY,
  gcTime: Number.POSITIVE_INFINITY,
}

/** Static reference data from `/v1/taxonomy/*` and `/v1/languages`. */
export function useTaxonomy() {
  const categories = useQuery({
    queryKey: ["taxonomy", "categories"],
    queryFn: async () =>
      unwrap(await api.GET("/v1/taxonomy/categories")).categories,
    ...forever,
  })
  const regions = useQuery({
    queryKey: ["taxonomy", "regions"],
    queryFn: async () => unwrap(await api.GET("/v1/taxonomy/regions")),
    ...forever,
  })
  const blocs = useQuery({
    queryKey: ["taxonomy", "blocs"],
    queryFn: async () => unwrap(await api.GET("/v1/taxonomy/blocs")).blocs,
    ...forever,
  })
  const languages = useQuery({
    queryKey: ["languages"],
    queryFn: async () => unwrap(await api.GET("/v1/languages")).languages,
    ...forever,
  })
  const sources = useQuery({
    queryKey: ["sources"],
    queryFn: async () => unwrap(await api.GET("/v1/sources")).sources,
    staleTime: 60_000,
  })
  return { categories, regions, blocs, languages, sources }
}

/** Facet fields shown next to filter options. */
export const FACET_FIELDS = [
  "type",
  "category",
  "subcategory",
  "continent",
  "country",
  "lang",
  "source",
] as const satisfies readonly ListField[]

export type FacetField = (typeof FACET_FIELDS)[number]
export type FacetCounts = Partial<Record<FacetField, Map<string, number>>>

/**
 * Counts per value for the current filter. For a field the filter already constrains, its counts
 * come from the filter *without* that field (disjunctive faceting), so the other options still
 * show how many items selecting them would add.
 */
export function useFacets(filter: Filter) {
  const constrained = FACET_FIELDS.filter((f) => (filter[f]?.length ?? 0) > 0)
  const open = FACET_FIELDS.filter((f) => !constrained.includes(f))
  const specs = [
    ...(open.length ? [{ fields: open as FacetField[], filter }] : []),
    ...constrained.map((field) => ({
      fields: [field],
      filter: { ...filter, [field]: [] },
    })),
  ]
  const results = useQueries({
    queries: specs.map((spec) => ({
      queryKey: ["facets", spec.fields.join(","), filterKey(spec.filter)],
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        getWithFilter<FacetsResponse>(
          "/v1/facets",
          spec.filter,
          { fields: spec.fields.join(",") },
          signal
        ),
      staleTime: 15_000,
      placeholderData: (prev: FacetsResponse | undefined) => prev,
    })),
  })
  const dataKey = results.map((r) => r.dataUpdatedAt).join(",")
  const counts = useMemo(() => {
    const out: FacetCounts = {}
    for (const result of results) {
      for (const [field, values] of Object.entries(result.data?.facets ?? {})) {
        out[field as FacetField] = new Map(
          values.map((v) => [v.value, v.count])
        )
      }
    }
    return out
    // eslint-disable-next-line react-hooks/exhaustive-deps -- recomputed when any result updates
  }, [dataKey])
  const total = results[0]?.data?.total_estimate ?? null
  return { counts, total, loading: results.some((r) => r.isFetching) }
}
