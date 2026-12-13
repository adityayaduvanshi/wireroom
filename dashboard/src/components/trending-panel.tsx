import { useQuery } from "@tanstack/react-query"
import { FlameIcon, XIcon } from "lucide-react"
import { useState } from "react"

import type { components } from "@/api/schema"
import { getWithFilter } from "@/api/client"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { type Filter, filterKey } from "@/lib/filter"
import { flag, timeAgo } from "@/lib/format"

type TrendingResponse = components["schemas"]["TrendingResponse"]

const WINDOWS = ["6h", "24h", "72h"] as const

type TrendingPanelProps = {
  filter: Filter
  setFilter: (next: (prev: Filter) => Filter) => void
}

/** Stories gaining coverage fastest for the current filter (`/v1/trending`). */
export function TrendingPanel({ filter, setFilter }: TrendingPanelProps) {
  const [window, setWindow] = useState<string>("24h")
  // Trending is computed from the database: full-text `q` and the story filter itself don't apply.
  const base: Filter = { ...filter, q: null, cluster_id: null, from: null }
  const trending = useQuery({
    queryKey: ["trending", window, filterKey(base)],
    queryFn: ({ signal }) =>
      getWithFilter<TrendingResponse>(
        "/v1/trending",
        base,
        { window, limit: 20 },
        signal
      ),
    refetchInterval: 60_000,
    placeholderData: (prev) => prev,
  })
  const stories = trending.data?.data ?? []
  const maxScore = Math.max(1, ...stories.map((s) => s.score))

  return (
    <div className="flex flex-col gap-3 p-4" data-testid="trending-panel">
      <div className="flex items-center gap-3">
        <ToggleGroup
          aria-label="Trending window"
          size="sm"
          variant="outline"
          value={[window]}
          onValueChange={(v) => v[0] && setWindow(v[0])}
        >
          {WINDOWS.map((w) => (
            <ToggleGroupItem key={w} value={w}>
              {w}
            </ToggleGroupItem>
          ))}
        </ToggleGroup>
        {filter.cluster_id && (
          <Button
            variant="outline"
            size="sm"
            onClick={() => setFilter((p) => ({ ...p, cluster_id: null }))}
          >
            <XIcon data-icon="inline-start" />
            Clear story filter
          </Button>
        )}
      </div>
      {trending.isPending ? (
        <div className="flex flex-col gap-2">
          {Array.from({ length: 5 }, (_, i) => (
            <Skeleton key={i} className="h-14 w-full" />
          ))}
        </div>
      ) : stories.length === 0 ? (
        <Empty>
          <EmptyHeader>
            <EmptyTitle>No trending stories</EmptyTitle>
            <EmptyDescription>
              A story appears here once several items cover it within the
              window.
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <ol className="flex flex-col">
          {stories.map((t, i) => {
            const active = filter.cluster_id === t.story.id
            return (
              <li key={t.story.id}>
                <button
                  type="button"
                  data-testid="trending-story"
                  aria-pressed={active}
                  onClick={() =>
                    setFilter((p) => ({
                      ...p,
                      cluster_id: active ? null : t.story.id,
                    }))
                  }
                  className="flex w-full items-start gap-3 rounded-lg px-2 py-2 text-left hover:bg-muted/50 aria-pressed:bg-muted"
                >
                  <span className="w-5 pt-0.5 text-right text-xs text-muted-foreground tabular-nums">
                    {i + 1}
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col gap-1">
                    <span className="line-clamp-2 text-sm leading-snug">
                      {t.lead?.title ?? t.story.title}
                    </span>
                    <span className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
                      <span>{flag(t.story.country)}</span>
                      <Badge variant="secondary">{t.sources} sources</Badge>
                      <span>
                        {t.items} items · {t.recent} recent
                      </span>
                      {t.story.category && (
                        <Badge variant="outline">{t.story.category}</Badge>
                      )}
                      <span>· {timeAgo(t.story.last_published_at)}</span>
                    </span>
                  </span>
                  <span
                    className="flex w-20 shrink-0 items-center gap-1 pt-1"
                    title={`score ${t.score}`}
                  >
                    <FlameIcon className="text-muted-foreground" />
                    <span className="h-1.5 flex-1 overflow-hidden rounded-full bg-muted">
                      <span
                        className="block h-full bg-primary"
                        style={{ width: `${(t.score / maxScore) * 100}%` }}
                      />
                    </span>
                  </span>
                </button>
              </li>
            )
          })}
        </ol>
      )}
    </div>
  )
}
