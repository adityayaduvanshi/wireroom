import { useId, useMemo, useState } from "react"

import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Field, FieldLabel, FieldSet, FieldLegend } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { formatCount } from "@/lib/format"

export type Option = { value: string; label: string; hint?: string }

type OptionListProps = {
  legend: string
  options: Option[]
  selected: string[]
  counts?: Map<string, number>
  onToggle: (value: string) => void
  /** Show a search box (long lists). */
  searchable?: boolean
  /** Rows shown before "show more". */
  limit?: number
}

/**
 * Checkbox list with facet counts. Selected options first, then by count (desc), then label.
 * Options without a count are kept (counts are estimates and lag the live feed).
 */
export function OptionList({
  legend,
  options,
  selected,
  counts,
  onToggle,
  searchable = false,
  limit = 8,
}: OptionListProps) {
  const [query, setQuery] = useState("")
  const [expanded, setExpanded] = useState(false)
  const baseId = useId()

  const sorted = useMemo(() => {
    const q = query.trim().toLowerCase()
    return options
      .filter(
        (o) =>
          !q ||
          o.label.toLowerCase().includes(q) ||
          o.value.toLowerCase().includes(q)
      )
      .sort((a, b) => {
        const sa = selected.includes(a.value) ? 1 : 0
        const sb = selected.includes(b.value) ? 1 : 0
        if (sa !== sb) return sb - sa
        const ca = counts?.get(a.value) ?? -1
        const cb = counts?.get(b.value) ?? -1
        if (ca !== cb) return cb - ca
        return a.label.localeCompare(b.label)
      })
  }, [options, selected, counts, query])

  const visible =
    expanded || query
      ? sorted
      : sorted.slice(0, Math.max(limit, selected.length))

  return (
    <FieldSet className="min-w-0">
      <FieldLegend variant="label">{legend}</FieldLegend>
      {searchable && (
        <Input
          aria-label={`Search ${legend}`}
          placeholder={`Search ${legend.toLowerCase()}…`}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
      )}
      <div className="flex flex-col gap-1.5">
        {visible.map((option) => {
          const id = `${baseId}-${option.value}`
          const count = counts?.get(option.value)
          return (
            <Field
              key={option.value}
              orientation="horizontal"
              className="min-w-0"
            >
              <Checkbox
                id={id}
                checked={selected.includes(option.value)}
                onCheckedChange={() => onToggle(option.value)}
              />
              <FieldLabel
                htmlFor={id}
                className="min-w-0 flex-1 overflow-hidden font-normal"
              >
                <span className="truncate" title={option.hint ?? option.label}>
                  {option.label}
                </span>
              </FieldLabel>
              {count !== undefined && (
                <Badge variant="secondary" className="shrink-0 tabular-nums">
                  {formatCount(count)}
                </Badge>
              )}
            </Field>
          )
        })}
        {visible.length === 0 && (
          <p className="text-xs text-muted-foreground">No matches.</p>
        )}
      </div>
      {!query && sorted.length > visible.length && (
        <Button variant="ghost" size="xs" onClick={() => setExpanded(true)}>
          Show all {sorted.length}
        </Button>
      )}
      {expanded && !query && (
        <Button variant="ghost" size="xs" onClick={() => setExpanded(false)}>
          Show fewer
        </Button>
      )}
    </FieldSet>
  )
}
