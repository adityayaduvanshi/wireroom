import { useMemo, useState } from "react"

import { Badge } from "@/components/ui/badge"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import {
  type Market,
  type Quote,
  useMarkets,
  useQuotes,
  useSparkline,
} from "@/hooks/use-markets"
import { cn } from "@/lib/utils"

const KINDS = [
  { value: "all", label: "All" },
  { value: "quote", label: "Stocks" },
  { value: "index", label: "Indices" },
  { value: "commodity", label: "Commodities" },
  { value: "crypto", label: "Crypto" },
  { value: "forex", label: "Forex" },
] as const

const STATE_LABEL: Record<string, string> = {
  open: "open",
  pre: "pre-market",
  post: "after hours",
  closed: "closed",
  continuous: "24/7",
  unknown: "unknown",
}

function stateVariant(state: string) {
  if (state === "open" || state === "continuous") return "default" as const
  if (state === "pre" || state === "post") return "secondary" as const
  return "outline" as const
}

function formatPrice(price: number): string {
  const digits = price >= 1000 ? 2 : price >= 1 ? 4 : 6
  return price.toLocaleString(undefined, {
    minimumFractionDigits: price >= 1000 ? 2 : 2,
    maximumFractionDigits: digits,
  })
}

function Change({ pct }: { pct: number | null | undefined }) {
  if (pct === null || pct === undefined) return <span>–</span>
  const text = `${pct > 0 ? "+" : ""}${pct.toFixed(2)}%`
  return (
    <Badge
      variant={pct < 0 ? "destructive" : "secondary"}
      className="tabular-nums"
    >
      {text}
    </Badge>
  )
}

/** A tiny line of the last day's 5-minute closes. */
function Sparkline({ symbol }: { symbol: string }) {
  const { data } = useSparkline(symbol)
  if (!data || data.length < 2)
    return <span className="text-xs text-muted-foreground">–</span>
  const min = Math.min(...data)
  const max = Math.max(...data)
  const span = max - min || 1
  const points = data
    .map(
      (v, i) =>
        `${(i / (data.length - 1)) * 96},${22 - ((v - min) / span) * 20}`
    )
    .join(" ")
  return (
    <svg
      viewBox="0 0 96 24"
      className="h-6 w-24 text-muted-foreground"
      aria-label={`${symbol}, last 24 hours`}
      role="img"
    >
      <polyline
        points={points}
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
      />
    </svg>
  )
}

function Exchanges({ markets }: { markets: Market[] | undefined }) {
  if (!markets)
    return (
      <div className="flex gap-2">
        {Array.from({ length: 6 }, (_, i) => (
          <Skeleton key={i} className="h-6 w-20" />
        ))}
      </div>
    )
  return (
    <div className="flex flex-wrap gap-1.5" data-testid="exchange-states">
      {markets.map((m) => (
        <Tooltip key={m.id}>
          <TooltipTrigger
            render={
              <Badge variant={stateVariant(m.state)} data-state={m.state}>
                {m.id} · {STATE_LABEL[m.state] ?? m.state}
              </Badge>
            }
          />
          <TooltipContent>
            {m.name} — local time {m.local_time.slice(11, 16)}
            {m.next_change &&
              `; ${STATE_LABEL[m.next_change.state] ?? m.next_change.state} at ${new Date(
                m.next_change.at
              ).toLocaleString()}`}
            {!m.holidays_configured && " (holidays not configured)"}
          </TooltipContent>
        </Tooltip>
      ))}
    </div>
  )
}

/** Watchlist of the latest quotes, live over WebSocket, with sparklines and exchange states. */
export function MarketsPanel() {
  const markets = useMarkets()
  const { quotes, flash, isLoading } = useQuotes()
  const [kind, setKind] = useState<string>("all")
  const rows = useMemo(
    () =>
      quotes
        .filter((q) => kind === "all" || q.kind === kind)
        .sort(
          (a, b) =>
            KINDS.findIndex((k) => k.value === a.kind) -
              KINDS.findIndex((k) => k.value === b.kind) ||
            a.symbol.localeCompare(b.symbol)
        ),
    [quotes, kind]
  )

  return (
    <div className="flex flex-col gap-3 p-3" data-testid="markets-panel">
      <Exchanges markets={markets.data?.markets} />
      <ToggleGroup
        aria-label="Market type"
        className="flex-wrap"
        size="sm"
        variant="outline"
        value={[kind]}
        onValueChange={(value) => setKind(value[0] ?? "all")}
      >
        {KINDS.map((k) => (
          <ToggleGroupItem key={k.value} value={k.value}>
            {k.label}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
      {isLoading ? (
        <Skeleton className="h-40 w-full" />
      ) : rows.length === 0 ? (
        <Empty>
          <EmptyHeader>
            <EmptyTitle>No quotes yet</EmptyTitle>
            <EmptyDescription>
              Crypto and forex arrive without a key. Stock and ETF quotes need a
              free Finnhub key in WIREROOM_FINNHUB_API_KEY.
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Symbol</TableHead>
              <TableHead className="max-sm:hidden">Name</TableHead>
              <TableHead className="text-right">Price</TableHead>
              <TableHead className="text-right">Change</TableHead>
              <TableHead>24h</TableHead>
              <TableHead>Market</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((q: Quote) => {
              const fresh = flash.has(q.symbol)
              return (
                <TableRow
                  key={q.symbol}
                  data-testid="quote-row"
                  data-symbol={q.symbol}
                  data-price={q.price}
                >
                  <TableCell className="font-medium">{q.symbol}</TableCell>
                  <TableCell className="max-w-48 truncate text-muted-foreground max-sm:hidden">
                    {q.name ?? "–"}
                  </TableCell>
                  <TableCell
                    className={cn(
                      "text-right tabular-nums transition-colors",
                      fresh && "bg-muted"
                    )}
                  >
                    {formatPrice(q.price)}
                    {q.currency && (
                      <span className="ml-1 text-xs text-muted-foreground">
                        {q.currency}
                      </span>
                    )}
                  </TableCell>
                  <TableCell className="text-right">
                    <Change pct={q.change_pct} />
                  </TableCell>
                  <TableCell>
                    <Sparkline symbol={q.symbol} />
                  </TableCell>
                  <TableCell className="text-xs text-muted-foreground">
                    {q.market_state
                      ? (STATE_LABEL[q.market_state] ?? q.market_state)
                      : "–"}
                  </TableCell>
                </TableRow>
              )
            })}
          </TableBody>
        </Table>
      )}
    </div>
  )
}
