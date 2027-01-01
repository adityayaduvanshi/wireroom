import { SearchIcon, XIcon } from "lucide-react"
import { useEffect, useState } from "react"

import { ThemeToggle } from "@/components/theme-toggle"
import { Badge } from "@/components/ui/badge"
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
} from "@/components/ui/input-group"
import { SidebarTrigger } from "@/components/ui/sidebar"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { useConnectionState, useSocket } from "@/hooks/use-socket"
import type { Filter } from "@/lib/filter"
import {
  REGION_PRESETS,
  TIME_WINDOWS,
  activePreset,
  type Bounds,
} from "@/lib/presets"

/** Typing pauses this long before the search runs (Enter searches at once). */
const SEARCH_DELAY_MS = 400

type TopBarProps = {
  filter: Filter
  setFilter: (next: (prev: Filter) => Filter) => void
  onRegion: (bounds: Bounds) => void
}

/** Sized by its own width (container queries), not the window: an open sidebar takes space too. */
export function TopBar({ filter, setFilter, onRegion }: TopBarProps) {
  const [query, setQuery] = useState(filter.q ?? "")
  const [syncedQ, setSyncedQ] = useState(filter.q)
  if (syncedQ !== filter.q) {
    // The URL changed the query (back/forward, reset): follow it. A search this box started
    // leaves the text alone, so a trailing space survives while the next word is typed.
    setSyncedQ(filter.q)
    if (query.trim() !== (filter.q ?? "")) setQuery(filter.q ?? "")
  }

  // Search as you type. Single letters wait for Enter: they match almost everything.
  useEffect(() => {
    const next = query.trim()
    if (next === (filter.q ?? "") || next.length === 1) return
    const timer = setTimeout(
      () => setFilter((prev) => ({ ...prev, q: next || null })),
      SEARCH_DELAY_MS
    )
    return () => clearTimeout(timer)
  }, [query, filter.q, setFilter])

  const submit = () =>
    setFilter((prev) => ({ ...prev, q: query.trim() || null }))
  const preset = activePreset(filter)

  return (
    <header className="@container shrink-0 border-b">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2 px-3 py-2">
        <SidebarTrigger />
        <form
          className="min-w-0 flex-1 @7xl:w-72 @7xl:flex-none"
          onSubmit={(event) => {
            event.preventDefault()
            submit()
          }}
        >
          <InputGroup>
            <InputGroupAddon>
              <SearchIcon />
            </InputGroupAddon>
            <InputGroupInput
              aria-label="Full-text search"
              placeholder="Search headlines…"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
            {filter.q && (
              <InputGroupAddon align="inline-end">
                <InputGroupButton
                  aria-label="Clear search"
                  size="icon-xs"
                  onClick={() => setFilter((prev) => ({ ...prev, q: null }))}
                >
                  <XIcon />
                </InputGroupButton>
              </InputGroupAddon>
            )}
          </InputGroup>
        </form>
        <div className="flex items-center gap-2 @7xl:order-last @7xl:ml-auto">
          <ConnectionBadge />
          <ThemeToggle />
        </div>
        {/* A second row that scrolls sideways when the header is narrow. */}
        <div className="-mx-3 flex w-[calc(100%+1.5rem)] items-center gap-3 overflow-x-auto px-3 @7xl:mx-0 @7xl:w-auto @7xl:px-0">
          <ToggleGroup
            aria-label="Time window"
            className="shrink-0"
            size="sm"
            variant="outline"
            value={filter.from ? [filter.from] : []}
            onValueChange={(value) =>
              setFilter((prev) => ({ ...prev, from: value[0] ?? null }))
            }
          >
            {TIME_WINDOWS.map((w) => (
              <ToggleGroupItem key={w} value={w}>
                {w}
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
          <ToggleGroup
            aria-label="Region"
            className="shrink-0"
            size="sm"
            value={preset ? [preset] : []}
            onValueChange={(value) => {
              const next = REGION_PRESETS.find((p) => p.id === value[0])
              if (!next) return
              setFilter((prev) => next.apply(prev))
              onRegion(next.bounds)
            }}
          >
            {REGION_PRESETS.map((p) => (
              <ToggleGroupItem key={p.id} value={p.id}>
                {p.label}
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
        </div>
      </div>
    </header>
  )
}

function ConnectionBadge() {
  const state = useConnectionState()
  const socket = useSocket()
  const [dropped, setDropped] = useState(0)
  useEffect(
    () =>
      socket.onMessage((msg) => {
        if (msg.op === "lag") setDropped(socket.droppedTotal)
      }),
    [socket]
  )
  const label = {
    open: "Live",
    connecting: "Connecting",
    reconnecting: "Reconnecting",
    closed: "Offline",
  }[state]
  return (
    <div
      className="flex items-center gap-2"
      data-testid="connection-state"
      data-state={state}
    >
      {dropped > 0 && (
        <Badge variant="destructive">lag: {dropped} dropped</Badge>
      )}
      <Badge
        variant={
          state === "open"
            ? "default"
            : state === "closed"
              ? "destructive"
              : "secondary"
        }
      >
        {label}
      </Badge>
    </div>
  )
}
