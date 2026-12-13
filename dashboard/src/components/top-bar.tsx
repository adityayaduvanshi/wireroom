import { SearchIcon, XIcon } from "lucide-react"
import { useEffect, useState } from "react"

import { Badge } from "@/components/ui/badge"
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
} from "@/components/ui/input-group"
import { SidebarTrigger } from "@/components/ui/sidebar"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { Separator } from "@/components/ui/separator"
import { useConnectionState, useSocket } from "@/hooks/use-socket"
import type { Filter } from "@/lib/filter"
import {
  REGION_PRESETS,
  TIME_WINDOWS,
  activePreset,
  type Bounds,
} from "@/lib/presets"

type TopBarProps = {
  filter: Filter
  setFilter: (next: (prev: Filter) => Filter) => void
  onRegion: (bounds: Bounds) => void
}

export function TopBar({ filter, setFilter, onRegion }: TopBarProps) {
  const [query, setQuery] = useState(filter.q ?? "")
  const [syncedQ, setSyncedQ] = useState(filter.q)
  if (syncedQ !== filter.q) {
    // The URL changed the query (back/forward, reset): follow it.
    setSyncedQ(filter.q)
    setQuery(filter.q ?? "")
  }

  const submit = () =>
    setFilter((prev) => ({ ...prev, q: query.trim() || null }))
  const preset = activePreset(filter)

  return (
    <header className="flex h-14 shrink-0 items-center gap-3 border-b px-3">
      <SidebarTrigger />
      <Separator orientation="vertical" className="h-6" />
      <form
        className="w-72"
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
      <ToggleGroup
        aria-label="Time window"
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
      <div className="ml-auto">
        <ConnectionBadge />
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
