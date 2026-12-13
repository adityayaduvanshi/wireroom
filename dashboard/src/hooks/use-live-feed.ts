import { useQuery } from "@tanstack/react-query"
import { useCallback, useEffect, useMemo, useRef, useState } from "react"

import { type ItemsPage, getWithFilter } from "@/api/client"
import { useSocket } from "@/hooks/use-socket"
import { type Filter, type Item, filterKey, liveFilter } from "@/lib/filter"

/** Items kept in memory; older ones fall off the end. */
export const FEED_CAP = 500
const FEED_SUB = "feed"

export type FeedEntry = { item: Item; live: boolean; receivedAt: number }

type LiveState = { key: string; live: FeedEntry[]; pending: FeedEntry[] }

/**
 * The feed for a filter: the newest page from REST (`GET /v1/items`), then live items from the
 * WebSocket subscription with the same filter. Live items are applied once per animation frame
 * (so bursts do not re-render per item), de-duplicated by id and capped at {@link FEED_CAP}.
 */
export function useLiveFeed(filter: Filter) {
  const socket = useSocket()
  const key = filterKey(filter)
  const initial = useQuery({
    queryKey: ["items", key],
    queryFn: ({ signal }) =>
      getWithFilter<ItemsPage>("/v1/items", filter, { limit: 100 }, signal),
  })

  // Live entries belong to the filter they were received for; a new filter starts empty.
  const [state, setState] = useState<LiveState>({ key, live: [], pending: [] })
  const current = state.key === key ? state : { key, live: [], pending: [] }
  const [paused, setPaused] = useState(false)
  const pausedRef = useRef(paused)
  const keyRef = useRef(key)
  const buffer = useRef<FeedEntry[]>([])
  const frame = useRef<number | null>(null)

  useEffect(() => {
    pausedRef.current = paused
  }, [paused])

  useEffect(() => {
    keyRef.current = key
    buffer.current = []
    socket.subscribe(FEED_SUB, liveFilter(filter))
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `key` identifies the filter
  }, [socket, key])

  useEffect(() => () => socket.unsubscribe(FEED_SUB), [socket])

  useEffect(() => {
    const flush = () => {
      frame.current = null
      const batch = buffer.current
      buffer.current = []
      if (batch.length === 0) return
      const newest = batch.reverse()
      setState((prev) => {
        const base =
          prev.key === keyRef.current
            ? prev
            : { key: keyRef.current, live: [], pending: [] }
        return pausedRef.current
          ? { ...base, pending: mergeNewest(newest, base.pending) }
          : { ...base, live: mergeNewest(newest, base.live) }
      })
    }
    return socket.onItem(({ subs, item }) => {
      if (!subs.includes(FEED_SUB)) return
      buffer.current.push({ item, live: true, receivedAt: Date.now() })
      if (frame.current === null) frame.current = requestAnimationFrame(flush)
    })
  }, [socket])

  const resume = useCallback(() => {
    setState((prev) => ({
      ...prev,
      live: mergeNewest(prev.pending, prev.live),
      pending: [],
    }))
    setPaused(false)
  }, [])

  const entries = useMemo(() => {
    const restEntries: FeedEntry[] = (initial.data?.data ?? []).map((item) => ({
      item,
      live: false,
      receivedAt: 0,
    }))
    return mergeNewest(current.live, restEntries)
  }, [current.live, initial.data])

  return {
    entries,
    liveCount: current.live.length,
    pendingCount: current.pending.length,
    paused,
    pause: () => setPaused(true),
    resume,
    query: initial,
  }
}

/** Prepends `incoming` (newest first) to `existing`, dropping duplicates and capping length. */
export function mergeNewest(
  incoming: FeedEntry[],
  existing: FeedEntry[]
): FeedEntry[] {
  const seen = new Set<string>()
  const out: FeedEntry[] = []
  for (const entry of [...incoming, ...existing]) {
    if (seen.has(entry.item.id)) continue
    seen.add(entry.item.id)
    out.push(entry)
    if (out.length >= FEED_CAP) break
  }
  return out
}
