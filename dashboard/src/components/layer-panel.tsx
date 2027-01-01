import { LayersIcon } from "lucide-react"
import { useState } from "react"

import { Badge } from "@/components/ui/badge"
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"
import type { LayerDef, LayerView } from "@/hooks/use-layers"
import { formatCount } from "@/lib/format"
import { cn } from "@/lib/utils"

type LayerPanelProps = {
  defs: LayerDef[] | undefined
  enabled: string[]
  views: LayerView[]
  onToggle: (id: string, on: boolean) => void
  /** Start expanded (only where the map has room for it). */
  defaultOpen?: boolean
}

/** Severity legend: the layer's colour ramp from low to high. */
function Legend({ def }: { def: LayerDef }) {
  const colors = def.style.severity_colors.length
    ? def.style.severity_colors
    : [def.style.color]
  return (
    <span
      aria-hidden
      className="h-2 w-10 shrink-0 rounded-full"
      style={{
        background:
          colors.length === 1
            ? colors[0]
            : `linear-gradient(to right, ${colors.join(", ")})`,
      }}
    />
  )
}

/**
 * Map layer toggles, built entirely from `/v1/layers`: a layer added to `config/layers.yaml`
 * appears here with its legend, with no dashboard change.
 */
export function LayerPanel({
  defs,
  enabled,
  views,
  onToggle,
  defaultOpen = true,
}: LayerPanelProps) {
  const [open, setOpen] = useState(defaultOpen)
  return (
    <Card
      size="sm"
      className={cn(
        "max-h-full max-w-full",
        open ? "w-72 overflow-y-auto" : "w-32"
      )}
    >
      <Collapsible open={open} onOpenChange={setOpen}>
        <CardHeader>
          <CollapsibleTrigger className="flex items-center gap-2 text-left">
            <LayersIcon />
            <CardTitle>Layers</CardTitle>
          </CollapsibleTrigger>
          {open && (
            <CardDescription>World events from public feeds</CardDescription>
          )}
        </CardHeader>
        <CollapsibleContent>
          <CardContent
            className="flex flex-col gap-2"
            data-testid="layer-panel"
          >
            {!defs &&
              Array.from({ length: 4 }, (_, i) => (
                <Skeleton key={i} className="h-6 w-full" />
              ))}
            {defs?.map((def) => {
              const on = enabled.includes(def.id)
              const view = views.find((v) => v.def.id === def.id)
              return (
                <label
                  key={def.id}
                  className="flex items-center gap-2 text-sm"
                  title={[
                    def.description,
                    def.attribution && `Data: ${def.attribution}`,
                  ]
                    .filter(Boolean)
                    .join("\n")}
                >
                  <Switch
                    size="sm"
                    checked={on}
                    onCheckedChange={(checked) => onToggle(def.id, checked)}
                    aria-label={`Show ${def.name}`}
                  />
                  <span className="min-w-0 flex-1 truncate">{def.name}</span>
                  <Legend def={def} />
                  {on && view && (
                    <Badge
                      variant="secondary"
                      data-testid={`layer-count-${def.id}`}
                      data-count={view.features.length}
                    >
                      {view.loading && view.features.length === 0
                        ? "…"
                        : formatCount(view.features.length)}
                    </Badge>
                  )}
                </label>
              )
            })}
          </CardContent>
        </CollapsibleContent>
      </Collapsible>
    </Card>
  )
}
