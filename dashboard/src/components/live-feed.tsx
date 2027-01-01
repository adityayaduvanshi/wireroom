import { useVirtualizer } from "@tanstack/react-virtual"
import { PauseIcon, PlayIcon } from "lucide-react"
import { useMemo, useRef } from "react"

import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import type { FeedEntry, useLiveFeed } from "@/hooks/use-live-feed"
import { cn } from "@/lib/utils"
import { flag, timeAgo } from "@/lib/format"

type Feed = ReturnType<typeof useLiveFeed>

type Group = { lead: FeedEntry; others: number }

/** Groups entries of the same story cluster under the newest one ("+N sources"). */
export function groupByCluster(entries: FeedEntry[]): Group[] {
  const groups: Group[] = []
  const index = new Map<string, Group>()
  for (const entry of entries) {
    const cluster = entry.item.cluster_id
    const existing = cluster ? index.get(cluster) : undefined
    if (existing) {
      existing.others += 1
      continue
    }
    const group = { lead: entry, others: 0 }
    groups.push(group)
    if (cluster) index.set(cluster, group)
  }
  return groups
}

export function LiveFeed({
  feed,
  onSelect,
}: {
  feed: Feed
  onSelect: (id: string) => void
}) {
  const groups = useMemo(() => groupByCluster(feed.entries), [feed.entries])
  const scroller = useRef<HTMLDivElement>(null)
  const virtualizer = useVirtualizer({
    count: groups.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => 76,
    // Heights belong to stories: new items on top would otherwise reuse the wrong ones.
    getItemKey: (index) => groups[index].lead.item.id,
    overscan: 8,
  })

  return (
    <section className="flex h-full min-h-0 flex-col" aria-label="Live feed">
      <div className="flex items-center gap-2 border-b px-3 py-2">
        <h2 className="text-sm font-medium">Live feed</h2>
        <Badge variant="secondary" data-testid="live-count">
          {feed.liveCount} live
        </Badge>
        {feed.paused && feed.pendingCount > 0 && (
          <Badge>{feed.pendingCount} new</Badge>
        )}
        <Button
          className="ml-auto"
          variant="ghost"
          size="sm"
          onClick={feed.paused ? feed.resume : feed.pause}
        >
          {feed.paused ? (
            <PlayIcon data-icon="inline-start" />
          ) : (
            <PauseIcon data-icon="inline-start" />
          )}
          {feed.paused ? "Resume" : "Pause"}
        </Button>
      </div>
      {feed.query.isPending ? (
        <div className="flex flex-col gap-3 p-3">
          {Array.from({ length: 6 }, (_, i) => (
            <Skeleton key={i} className="h-14 w-full" />
          ))}
        </div>
      ) : groups.length === 0 ? (
        <Empty>
          <EmptyHeader>
            <EmptyTitle>No items</EmptyTitle>
            <EmptyDescription>
              Nothing matches this filter yet. New items appear here as they
              arrive.
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <div
          ref={scroller}
          className="min-h-0 flex-1 overflow-auto"
          data-testid="feed-list"
        >
          <div
            className="relative w-full"
            style={{ height: virtualizer.getTotalSize() }}
          >
            {virtualizer.getVirtualItems().map((row) => {
              const { lead, others } = groups[row.index]
              return (
                <div
                  key={lead.item.id}
                  ref={virtualizer.measureElement}
                  data-index={row.index}
                  className="absolute top-0 left-0 w-full"
                  style={{ transform: `translateY(${row.start}px)` }}
                >
                  <FeedRow entry={lead} others={others} onSelect={onSelect} />
                </div>
              )
            })}
          </div>
        </div>
      )}
    </section>
  )
}

function FeedRow({
  entry,
  others,
  onSelect,
}: {
  entry: FeedEntry
  others: number
  onSelect: (id: string) => void
}) {
  const { item } = entry
  return (
    <button
      type="button"
      onClick={() => onSelect(item.id)}
      data-testid={entry.live ? "feed-item-live" : "feed-item"}
      className={cn(
        "flex w-full flex-col gap-1 border-b px-3 py-2 text-left transition-colors hover:bg-muted/50",
        entry.live && "animate-in bg-primary/5 duration-700 fade-in"
      )}
    >
      <span className="line-clamp-2 text-sm leading-snug">{item.title}</span>
      <span className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
        {entry.live && <Badge>live</Badge>}
        <span>{flag(item.region?.country)}</span>
        <span className="truncate">{item.source.name}</span>
        <span>·</span>
        <span>{timeAgo(item.published_at)}</span>
        {item.category && <Badge variant="outline">{item.category}</Badge>}
        {others > 0 && <Badge variant="secondary">+{others} sources</Badge>}
      </span>
    </button>
  )
}
