import {
  keepPreviousData,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { useEffect, useState } from "react"

import { type Preview, type RetentionSettings, adminApi } from "@/lib/admin"

/** `value`, updated only after it has been stable for `ms`. */
export function useDebounced<T>(value: T, ms: number): T {
  const [settled, setSettled] = useState(value)
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), ms)
    return () => clearTimeout(timer)
  }, [value, ms])
  return settled
}

const VIEW_KEY = ["admin-retention"] as const

/** Settings, sizes, presets, runs and changes (refreshed every 30 s). */
export function useAdminView() {
  return useQuery({
    queryKey: VIEW_KEY,
    queryFn: ({ signal }) => adminApi.view(signal),
    refetchInterval: 30_000,
    retry: false,
  })
}

/** What `settings` would delete now and the projected size (debounced while editing). */
export function useRetentionPreview(settings: RetentionSettings | undefined) {
  const settled = useDebounced(settings, 400)
  return useQuery<Preview>({
    queryKey: ["admin-preview", settled ? JSON.stringify(settled) : null],
    queryFn: ({ signal }) =>
      settled
        ? adminApi.preview(settled, signal)
        : Promise.reject(new Error("no settings")),
    enabled: settled !== undefined,
    placeholderData: keepPreviousData,
    retry: false,
  })
}

export function useSaveRetention() {
  const client = useQueryClient()
  return useMutation({
    mutationFn: adminApi.save,
    onSuccess: (view) => client.setQueryData(VIEW_KEY, view),
  })
}

export function useRunRetention() {
  const client = useQueryClient()
  return useMutation({
    mutationFn: adminApi.run,
    onSuccess: () => client.invalidateQueries({ queryKey: VIEW_KEY }),
  })
}
