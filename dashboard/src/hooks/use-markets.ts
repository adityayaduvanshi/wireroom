import { useQuery } from "@tanstack/react-query"
import { useEffect, useMemo, useRef, useState } from "react"

import type { components } from "@/api/schema"
import { useSocket } from "@/hooks/use-socket"
import { API_URL } from "@/lib/config"

export type Quote = components["schemas"]["Quote"]
export type Market = components["schemas"]["MarketBody"]
type QuotesBody = components["schemas"]["QuotesBody"]
type MarketsBody = components["schemas"]["MarketsBody"]
type HistoryBody = components["schemas"]["HistoryBody"]

/** Market kinds served as quotes. */
export const MARKET_TYPES = [
  "quote",
  "index",
  "commodity",
  "crypto",
  "forex",
] as const

const SUB = "markets"

async function getJson<T>(path: string, signal?: AbortSignal): Promise<T> {
  const response = await fetch(`${API_URL}${path}`, {
    signal,
    headers: { accept: "application/json" },
  })
  if (!response.ok) throw new Error(`${path}: HTTP ${response.status}`)
  return (await response.json()) as T
}

/** Exchanges and their session state (`/v1/markets`), refreshed every minute. */
export function useMarkets() {
  return useQuery({
    queryKey: ["markets"],
    queryFn: ({ signal }) => getJson<MarketsBody>("/v1/markets", signal),
    refetchInterval: 60_000,
  })
}

/**
 * The latest quote of every symbol: `/v1/quotes`, then live `update` frames from a WebSocket
 * subscription to the market types (already coalesced per symbol by the server). Updates are
 * applied once per animation frame.
 */
export function useQuotes() {
  const socket = useSocket()
  const initial = useQuery({
    queryKey: ["quotes"],
    queryFn: ({ signal }) =>
      getJson<QuotesBody>("/v1/quotes?limit=500", signal),
    refetchInterval: 5 * 60_000,
  })
  const [live, setLive] = useState<Record<string, Quote>>({})
  /** Symbols updated in the last moment (for a brief highlight). */
  const [flash, setFlash] = useState<ReadonlySet<string>>(new Set())
  const pending = useRef<Record<string, Quote>>({})
  const frame = useRef<number | null>(null)
  const clear = useRef<number | undefined>(undefined)

  useEffect(() => {
    socket.subscribe(SUB, { type: [...MARKET_TYPES] })
    const off = socket.onMessage((msg) => {
      if (msg.op !== "update") return
      const quote = msg.data as Quote
      pending.current[quote.symbol] = quote
      if (frame.current !== null) return
      frame.current = requestAnimationFrame(() => {
        frame.current = null
        const batch = pending.current
        pending.current = {}
        setLive((prev) => ({ ...prev, ...batch }))
        setFlash(new Set(Object.keys(batch)))
        clearTimeout(clear.current)
        clear.current = window.setTimeout(() => setFlash(new Set()), 1200)
      })
    })
    return () => {
      off()
      socket.unsubscribe(SUB)
      if (frame.current !== null) cancelAnimationFrame(frame.current)
      clearTimeout(clear.current)
    }
  }, [socket])

  const quotes = useMemo(() => {
    const bySymbol = new Map<string, Quote>()
    for (const q of initial.data?.data ?? []) bySymbol.set(q.symbol, q)
    for (const [symbol, q] of Object.entries(live)) {
      const known = bySymbol.get(symbol)
      if (!known || q.ts >= known.ts) bySymbol.set(symbol, q)
    }
    return [...bySymbol.values()]
  }, [initial.data, live])

  return { quotes, flash, isLoading: initial.isLoading, error: initial.error }
}

/** Closing prices for a sparkline: 5-minute candles over the last day. */
export function useSparkline(symbol: string) {
  return useQuery({
    queryKey: ["history", symbol, "5m"],
    queryFn: ({ signal }) =>
      getJson<HistoryBody>(
        `/v1/quotes/${encodeURIComponent(symbol)}/history?interval=5m&from=24h`,
        signal
      ),
    staleTime: 5 * 60_000,
    select: (body) => body.data.map((c) => c.c),
  })
}
