import { useQuery } from "@tanstack/react-query"
import { ExternalLinkIcon } from "lucide-react"

import { api, unwrap } from "@/api/client"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Separator } from "@/components/ui/separator"
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import type { Item } from "@/lib/filter"
import { flag, timeAgo } from "@/lib/format"

type ItemDrawerProps = { id: string | null; onClose: () => void }

/** Every field of one item, including per-field classification provenance (debugging enrichment). */
export function ItemDrawer({ id, onClose }: ItemDrawerProps) {
  const item = useQuery({
    queryKey: ["item", id],
    queryFn: async () =>
      unwrap(
        await api.GET("/v1/items/{id}", { params: { path: { id: id ?? "" } } })
      ),
    enabled: id !== null,
  })
  const data = item.data

  return (
    <Sheet open={id !== null} onOpenChange={(open) => !open && onClose()}>
      <SheetContent
        className="overflow-y-auto data-[side=right]:w-full data-[side=right]:sm:max-w-xl"
        data-testid="item-drawer"
      >
        <SheetHeader className="pr-12">
          <SheetTitle>{data?.title ?? "Item"}</SheetTitle>
          <SheetDescription>
            {data ? `${data.source.name} · ${timeAgo(data.published_at)}` : id}
          </SheetDescription>
        </SheetHeader>
        <div className="flex flex-col gap-4 px-4 pb-6">
          {item.isPending && <Skeleton className="h-40 w-full" />}
          {item.error && (
            <Alert variant="destructive">
              <AlertTitle>Could not load the item</AlertTitle>
              <AlertDescription>{item.error.message}</AlertDescription>
            </Alert>
          )}
          {data && (
            <>
              {data.summary && (
                <p className="text-sm text-muted-foreground">{data.summary}</p>
              )}
              {data.url && (
                <Button
                  variant="outline"
                  size="sm"
                  render={
                    <a
                      href={data.url}
                      target="_blank"
                      rel="noopener noreferrer"
                    />
                  }
                >
                  <ExternalLinkIcon data-icon="inline-start" />
                  Open article
                </Button>
              )}
              <div className="flex flex-wrap gap-1.5">
                <Badge>{data.item_type}</Badge>
                {data.category && (
                  <Badge variant="secondary">{data.category}</Badge>
                )}
                {data.subcategory && (
                  <Badge variant="secondary">{data.subcategory}</Badge>
                )}
                <Badge variant="outline">{data.language}</Badge>
                {(data.tags ?? []).map((t) => (
                  <Badge key={t} variant="outline">
                    #{t}
                  </Badge>
                ))}
              </div>
              <Separator />
              <Table>
                <TableBody>
                  {fields(data).map(([label, value]) => (
                    <TableRow key={label}>
                      <TableCell className="w-36 text-muted-foreground">
                        {label}
                      </TableCell>
                      <TableCell className="font-mono text-xs break-all whitespace-normal">
                        {value}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
              <Separator />
              <h3 className="text-sm font-medium">Classification provenance</h3>
              <Table data-testid="provenance">
                <TableHeader>
                  <TableRow>
                    <TableHead>Field</TableHead>
                    <TableHead>Set by</TableHead>
                    <TableHead>Confidence</TableHead>
                    <TableHead>Detail</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {Object.entries(data.classification ?? {}).map(
                    ([field, p]) => (
                      <TableRow key={field}>
                        <TableCell>{field}</TableCell>
                        <TableCell>
                          <Badge variant="outline">{p.source}</Badge>
                        </TableCell>
                        <TableCell className="tabular-nums">
                          {Number(p.confidence).toFixed(2)}
                        </TableCell>
                        <TableCell className="text-xs text-muted-foreground">
                          {p.detail ?? "—"}
                        </TableCell>
                      </TableRow>
                    )
                  )}
                </TableBody>
              </Table>
              <details>
                <summary className="cursor-pointer text-sm text-muted-foreground">
                  Raw JSON
                </summary>
                <pre className="mt-2 overflow-auto rounded-lg bg-muted p-3 font-mono text-xs">
                  {JSON.stringify(data, null, 2)}
                </pre>
              </details>
            </>
          )}
        </div>
      </SheetContent>
    </Sheet>
  )
}

function fields(item: Item): [string, string][] {
  const r = item.region ?? {}
  return [
    ["id", item.id],
    [
      "source",
      `${item.source.name} (${item.source.id}), tier ${item.source.reliability_tier}`,
    ],
    ["published", item.published_at],
    ["ingested", item.ingested_at],
    [
      "region",
      [
        r.continent,
        r.subregion,
        `${flag(r.country)} ${r.country ?? ""}`,
        r.state,
        r.city,
      ]
        .filter((v) => v && String(v).trim())
        .join(" › ") || "—",
    ],
    ["scope", item.scope ?? "—"],
    [
      "geo",
      item.geo
        ? `${item.geo.lat.toFixed(4)}, ${item.geo.lon.toFixed(4)} (${item.geo_precision ?? "?"})`
        : "—",
    ],
    ["importance", Number(item.importance).toFixed(2)],
    [
      "sentiment",
      item.sentiment === null || item.sentiment === undefined
        ? "—"
        : Number(item.sentiment).toFixed(2),
    ],
    ["cluster", item.cluster_id ?? "—"],
    [
      "entities",
      [
        ...(item.entities?.people ?? []),
        ...(item.entities?.orgs ?? []),
        ...(item.entities?.tickers ?? []),
      ].join(", ") || "—",
    ],
  ]
}
