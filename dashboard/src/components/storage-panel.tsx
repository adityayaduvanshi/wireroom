import { useQuery } from "@tanstack/react-query"
import { SettingsIcon } from "lucide-react"

import { api, unwrap } from "@/api/client"
import type { components } from "@/api/schema"
import { Badge } from "@/components/ui/badge"
import { buttonVariants } from "@/components/ui/button"
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import {
  Progress,
  ProgressLabel,
  ProgressValue,
} from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { formatCount, timeAgo } from "@/lib/format"
import { formatBytes, formatKeep } from "@/lib/retention"

type StorageStatus = components["schemas"]["StorageStatus"]

/** Database size and retention from `/v1/system/storage` (read-only). */
export function StoragePanel() {
  const storage = useQuery({
    queryKey: ["system-storage"],
    queryFn: async () => unwrap(await api.GET("/v1/system/storage")),
    refetchInterval: 60_000,
  })
  if (storage.isError) {
    return (
      <p className="p-3 text-sm text-muted-foreground">
        Storage status unavailable: {String(storage.error)}
      </p>
    )
  }
  if (!storage.data) return <Skeleton className="m-3 h-40" />
  return <StorageView data={storage.data} />
}

function StorageView({ data }: { data: StorageStatus }) {
  const run = data.last_run
  return (
    <div className="grid grid-cols-1 gap-3 p-3 lg:grid-cols-[minmax(0,1fr)_minmax(0,2fr)]">
      <Card size="sm">
        <CardHeader>
          <CardTitle>Database</CardTitle>
          <CardDescription>PostgreSQL size</CardDescription>
          <CardAction className="flex gap-1">
            {data.pressure && <Badge variant="destructive">pressure</Badge>}
            {data.paused && <Badge variant="secondary">paused</Badge>}
          </CardAction>
        </CardHeader>
        <CardContent className="flex flex-col gap-3 text-sm">
          {data.quota_bytes != null ? (
            <Progress value={Math.min(100, data.used_pct ?? 0)}>
              <ProgressLabel>
                {formatBytes(data.db_bytes)} of {formatBytes(data.quota_bytes)}
              </ProgressLabel>
              <ProgressValue>{() => `${data.used_pct ?? 0}%`}</ProgressValue>
            </Progress>
          ) : (
            <p className="text-2xl font-semibold tabular-nums">
              {formatBytes(data.db_bytes)}
            </p>
          )}
          <p className="text-muted-foreground">
            {run
              ? `Last clean-up ${timeAgo(run.finished_at)}: ${formatCount(run.deleted)} rows deleted${run.error ? " (with an error)" : ""}.`
              : "No clean-up has run yet."}
          </p>
          <a
            href="/admin"
            className={buttonVariants({ variant: "outline", size: "sm" })}
          >
            <SettingsIcon data-icon="inline-start" />
            Change retention
          </a>
          <p className="text-xs text-muted-foreground">
            The admin page works only on the machine running Wireroom.
          </p>
        </CardContent>
      </Card>
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Data</TableHead>
            <TableHead>Kept for</TableHead>
            <TableHead className="hidden md:table-cell">Meaning</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {data.retention.map((r) => (
            <TableRow key={r.target}>
              <TableCell className="font-medium">{r.label}</TableCell>
              <TableCell className="whitespace-nowrap">
                {formatKeep(r.keep_secs ?? null)}
                {r.effective_secs !== r.keep_secs && (
                  <Badge variant="destructive" className="ml-2">
                    now {formatKeep(r.effective_secs ?? null)}
                  </Badge>
                )}
              </TableCell>
              <TableCell className="hidden text-xs whitespace-normal text-muted-foreground md:table-cell">
                {r.description}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </div>
  )
}
