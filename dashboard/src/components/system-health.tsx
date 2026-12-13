import { useQuery } from "@tanstack/react-query"
import { useEffect, useMemo, useState } from "react"

import { api, unwrap } from "@/api/client"
import { Badge } from "@/components/ui/badge"
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { useConnectionState, useSocket } from "@/hooks/use-socket"
import { useTaxonomy } from "@/hooks/use-taxonomy"
import { formatCount, timeAgo } from "@/lib/format"

type SystemFrame = { status?: string; items_last_hour?: number; at: number }

const STATUS_ORDER: Record<string, number> = {
  circuit_open: 0,
  failing: 1,
  degraded: 2,
  ok: 3,
}

/** Pipeline and source health from `/v1/system/status`, `/v1/sources` and the `system` channel. */
export function SystemHealth() {
  const status = useQuery({
    queryKey: ["system-status"],
    queryFn: async () => unwrap(await api.GET("/v1/system/status")),
    refetchInterval: 10_000,
  })
  const { sources } = useTaxonomy()
  const socket = useSocket()
  const connection = useConnectionState()
  const [frame, setFrame] = useState<SystemFrame | null>(null)
  const [query, setQuery] = useState("")

  useEffect(() => {
    socket.joinChannel("system")
    return socket.onMessage((msg) => {
      if (msg.op !== "system") return
      const data = (msg.data ?? {}) as Omit<SystemFrame, "at">
      setFrame({ ...data, at: Date.now() })
    })
  }, [socket])

  const rows = useMemo(() => {
    const q = query.trim().toLowerCase()
    return (sources.data ?? [])
      .filter((s) => !q || s.name.toLowerCase().includes(q) || s.id.includes(q))
      .sort(
        (a, b) =>
          (STATUS_ORDER[a.health.status] ?? 9) -
            (STATUS_ORDER[b.health.status] ?? 9) || a.name.localeCompare(b.name)
      )
  }, [sources.data, query])

  const s = status.data
  return (
    <div className="flex flex-col gap-4 p-4" data-testid="system-health">
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-5">
        <Stat
          title="Status"
          value={s?.status ?? "…"}
          badge={s?.status === "ok" ? "default" : "destructive"}
        />
        <Stat
          title="Items stored"
          value={formatCount(s?.pipeline?.items_total)}
          hint={`${formatCount(s?.pipeline?.items_last_hour)} in the last hour`}
        />
        <Stat
          title="Outbox"
          value={`${formatCount(s?.pipeline?.outbox_unpublished)} / ${formatCount(s?.pipeline?.outbox_unindexed)}`}
          hint="unpublished / unindexed"
        />
        <Stat
          title="Enricher lag"
          value={formatCount(s?.bus?.enricher_pending)}
          hint={Object.entries(s?.bus?.streams ?? {})
            .map(([k, v]) => `${k} ${formatCount(v)}`)
            .join(" · ")}
        />
        <Stat
          title="WebSocket"
          value={connection}
          hint={
            frame
              ? `system update ${timeAgo(new Date(frame.at).toISOString())}`
              : "waiting for system channel"
          }
        />
      </div>
      <Card size="sm">
        <CardHeader>
          <CardTitle>Dependencies</CardTitle>
          <CardDescription>
            Search: {formatCount(s?.search?.documents)} documents
            {s?.search?.is_indexing ? " (indexing)" : ""}
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-wrap gap-2">
          {status.isPending && <Skeleton className="h-6 w-64" />}
          {(s?.dependencies ?? []).map((d) => (
            <Badge
              key={d.name}
              variant={d.ok ? "secondary" : "destructive"}
              title={d.error ?? undefined}
            >
              {d.name} {d.ok ? "ok" : "down"} · {d.latency_ms} ms
            </Badge>
          ))}
        </CardContent>
      </Card>
      <Card size="sm">
        <CardHeader>
          <CardTitle>Sources</CardTitle>
          <CardDescription>
            {Object.entries(s?.sources?.by_status ?? {})
              .map(([k, v]) => `${v} ${k}`)
              .join(" · ")}
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-2">
          <Input
            aria-label="Search sources"
            placeholder="Search sources…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Source</TableHead>
                <TableHead>Status</TableHead>
                <TableHead>Last success</TableHead>
                <TableHead className="text-right">Items</TableHead>
                <TableHead className="text-right">Failures</TableHead>
                <TableHead className="text-right">Interval</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.slice(0, 200).map((src) => (
                <TableRow key={src.id}>
                  <TableCell
                    className="max-w-64 truncate"
                    title={src.url ?? undefined}
                  >
                    {src.name}
                  </TableCell>
                  <TableCell>
                    <Badge
                      variant={
                        src.health.status === "ok" ? "secondary" : "destructive"
                      }
                    >
                      {src.health.status}
                    </Badge>
                  </TableCell>
                  <TableCell>{timeAgo(src.health.last_success_at)}</TableCell>
                  <TableCell className="text-right tabular-nums">
                    {formatCount(src.health.items_total)}
                  </TableCell>
                  <TableCell className="text-right tabular-nums">
                    {formatCount(src.health.failures_total)}
                  </TableCell>
                  <TableCell className="text-right tabular-nums">
                    {src.health.interval_seconds
                      ? `${Math.round(src.health.interval_seconds / 60)} min`
                      : "—"}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </CardContent>
      </Card>
    </div>
  )
}

function Stat({
  title,
  value,
  hint,
  badge,
}: {
  title: string
  value: string
  hint?: string
  badge?: "default" | "destructive"
}) {
  return (
    <Card size="sm">
      <CardHeader>
        <CardDescription>{title}</CardDescription>
        <CardTitle className="tabular-nums">
          {badge ? <Badge variant={badge}>{value}</Badge> : value}
        </CardTitle>
      </CardHeader>
      {hint && (
        <CardContent className="truncate text-xs text-muted-foreground">
          {hint}
        </CardContent>
      )}
    </Card>
  )
}
