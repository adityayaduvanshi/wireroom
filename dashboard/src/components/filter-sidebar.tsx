import { CopyIcon, FilterXIcon, BracesIcon } from "lucide-react"
import { useMemo, useState } from "react"
import { toast } from "sonner"

import { OptionList, type Option } from "@/components/option-list"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog"
import {
  Field,
  FieldDescription,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import {
  Sidebar,
  SidebarContent,
  SidebarGroup,
  SidebarGroupContent,
  SidebarHeader,
  SidebarSeparator,
} from "@/components/ui/sidebar"
import { Slider } from "@/components/ui/slider"
import { Switch } from "@/components/ui/switch"
import { useFacets, useTaxonomy } from "@/hooks/use-taxonomy"
import type { ViewState } from "@/hooks/use-url-filter"
import {
  type Filter,
  type ListField,
  activeCount,
  cleanFilter,
  toggleValue,
} from "@/lib/filter"
import { flag, formatCount } from "@/lib/format"

const ITEM_TYPES = [
  "news",
  "event",
  "quote",
  "crypto",
  "forex",
  "commodity",
  "index",
  "weather",
  "social",
]

type FilterSidebarProps = {
  filter: Filter
  setFilter: (next: Filter | ((prev: Filter) => Filter)) => void
  view: ViewState
  setView: (next: Partial<ViewState>) => void
}

/** Filter builder generated from the taxonomy endpoints, with facet counts on every option. */
export function FilterSidebar({
  filter,
  setFilter,
  view,
  setView,
}: FilterSidebarProps) {
  const { categories, regions, blocs, languages, sources } = useTaxonomy()
  const { counts, total } = useFacets(filter)
  const toggle = (field: ListField) => (value: string) =>
    setFilter((prev) => toggleValue(prev, field, value))

  const options = useMemo(() => {
    const cats = categories.data ?? []
    const top: Option[] = cats
      .filter((c) => !c.parent)
      .map((c) => ({ value: c.id, label: c.name }))
    const selectedTop = filter.category ?? []
    const subs: Option[] = cats
      .filter(
        (c) =>
          c.parent &&
          (selectedTop.length === 0 || selectedTop.includes(c.parent))
      )
      .map((c) => ({
        value: c.id,
        label: c.name,
        hint: c.definition ?? undefined,
      }))
    return {
      type: ITEM_TYPES.map((t) => ({ value: t, label: t })),
      category: top,
      subcategory: subs,
      continent: (regions.data?.continents ?? []).map((c) => ({
        value: c.id,
        label: c.name,
      })),
      country: (regions.data?.countries ?? []).map((c) => ({
        value: c.code,
        label: `${flag(c.code)} ${c.name}`,
      })),
      bloc: (blocs.data ?? []).map((b) => ({
        value: b.id,
        label: `${b.id} · ${b.name}`,
        hint: b.note ?? undefined,
      })),
      lang: (languages.data ?? []).map((l) => ({
        value: l.code,
        label: `${l.name} (${l.code})`,
      })),
      source: (sources.data ?? []).map((s) => ({
        value: s.id,
        label: s.name,
        hint: s.url ?? undefined,
      })),
    }
  }, [
    categories.data,
    regions.data,
    blocs.data,
    languages.data,
    sources.data,
    filter.category,
  ])

  // Countries and languages: only those with items (or selected) by default; search finds the rest.
  const withCounts = (list: Option[], field: "country" | "lang" | "source") =>
    list.filter(
      (o) =>
        (counts[field]?.get(o.value) ?? 0) > 0 ||
        (filter[field] ?? []).includes(o.value)
    )

  return (
    <Sidebar collapsible="offcanvas">
      <SidebarHeader>
        <div className="flex items-center gap-2 px-1">
          <span className="font-heading text-base font-semibold">Wireroom</span>
          <Badge variant="outline">test dashboard</Badge>
        </div>
        <div className="flex items-center gap-2 px-1 text-xs text-muted-foreground">
          <span data-testid="match-estimate">
            {total === null ? "…" : `≈ ${formatCount(total)} matching items`}
          </span>
          {activeCount(filter) > 0 && (
            <Badge variant="secondary">{activeCount(filter)} filters</Badge>
          )}
        </div>
        <div className="flex gap-2">
          <FilterJsonDialog filter={filter} />
          <Button
            variant="outline"
            size="sm"
            onClick={() => setFilter({})}
            disabled={activeCount(filter) === 0}
          >
            <FilterXIcon data-icon="inline-start" />
            Reset
          </Button>
        </div>
      </SidebarHeader>
      <SidebarSeparator />
      <SidebarContent>
        <SidebarGroup>
          <SidebarGroupContent className="flex flex-col gap-5 px-1">
            <OptionList
              legend="Type"
              options={options.type}
              selected={filter.type ?? []}
              counts={counts.type}
              onToggle={toggle("type")}
              limit={4}
            />
            <OptionList
              legend="Category"
              options={options.category}
              selected={filter.category ?? []}
              counts={counts.category}
              onToggle={toggle("category")}
            />
            {options.subcategory.length > 0 &&
              (filter.category?.length ?? 0) > 0 && (
                <OptionList
                  legend="Subcategory"
                  options={options.subcategory}
                  selected={filter.subcategory ?? []}
                  counts={counts.subcategory}
                  onToggle={toggle("subcategory")}
                  searchable
                />
              )}
            <OptionList
              legend="Continent"
              options={options.continent}
              selected={filter.continent ?? []}
              counts={counts.continent}
              onToggle={toggle("continent")}
              limit={6}
            />
            <OptionList
              legend="Country"
              options={
                withCounts(options.country, "country").length
                  ? withCounts(options.country, "country")
                  : options.country
              }
              selected={filter.country ?? []}
              counts={counts.country}
              onToggle={toggle("country")}
              searchable
            />
            <OptionList
              legend="Bloc"
              options={options.bloc}
              selected={filter.bloc ?? []}
              onToggle={toggle("bloc")}
              limit={5}
            />
            <OptionList
              legend="Language"
              options={
                withCounts(options.lang, "lang").length
                  ? withCounts(options.lang, "lang")
                  : options.lang
              }
              selected={filter.lang ?? []}
              counts={counts.lang}
              onToggle={toggle("lang")}
              searchable
            />
            <OptionList
              legend="Source"
              options={options.source}
              selected={filter.source ?? []}
              counts={counts.source}
              onToggle={toggle("source")}
              searchable
              limit={6}
            />
            <ScoresFields filter={filter} setFilter={setFilter} />
            <TextListFields filter={filter} setFilter={setFilter} />
            <FieldGroup>
              <Field orientation="horizontal">
                <Switch
                  id="has-image"
                  checked={filter.has_image === true}
                  onCheckedChange={(checked) =>
                    setFilter((p) => ({
                      ...p,
                      has_image: checked ? true : null,
                    }))
                  }
                />
                <FieldLabel htmlFor="has-image">
                  Only items with an image
                </FieldLabel>
              </Field>
              <Field orientation="horizontal">
                <Switch
                  id="follow-map"
                  checked={view.follow_map}
                  onCheckedChange={(checked) => {
                    setView({ follow_map: checked })
                    if (!checked) setFilter((p) => ({ ...p, bbox: null }))
                  }}
                />
                <FieldLabel htmlFor="follow-map">Filter to map view</FieldLabel>
              </Field>
            </FieldGroup>
          </SidebarGroupContent>
        </SidebarGroup>
      </SidebarContent>
    </Sidebar>
  )
}

function ScoresFields({
  filter,
  setFilter,
}: Pick<FilterSidebarProps, "filter" | "setFilter">) {
  const importance = filter.importance_min ?? 0
  const sentiment: [number, number] = [
    filter.sentiment_min ?? -1,
    filter.sentiment_max ?? 1,
  ]
  const severity = filter.severity_min ?? 0
  return (
    <FieldGroup>
      <Field>
        <FieldLabel>Importance ≥ {importance.toFixed(2)}</FieldLabel>
        <Slider
          aria-label="Minimum importance"
          min={0}
          max={1}
          step={0.05}
          value={[importance]}
          onValueChange={(value) => {
            const v = Array.isArray(value) ? value[0] : value
            setFilter((p) => ({ ...p, importance_min: v > 0 ? v : null }))
          }}
        />
      </Field>
      <Field>
        <FieldLabel>
          Sentiment {sentiment[0].toFixed(1)} … {sentiment[1].toFixed(1)}
        </FieldLabel>
        <Slider
          aria-label="Sentiment range"
          min={-1}
          max={1}
          step={0.1}
          value={sentiment}
          onValueChange={(value) => {
            const [lo, hi] = Array.isArray(value) ? value : [value, value]
            setFilter((p) => ({
              ...p,
              sentiment_min: lo > -1 ? lo : null,
              sentiment_max: hi < 1 ? hi : null,
            }))
          }}
        />
        <FieldDescription>
          Sentiment scoring arrives with milestone M4.
        </FieldDescription>
      </Field>
      <Field>
        <FieldLabel>Event severity ≥ {severity.toFixed(2)}</FieldLabel>
        <Slider
          aria-label="Minimum event severity"
          min={0}
          max={1}
          step={0.05}
          value={[severity]}
          onValueChange={(value) => {
            const v = Array.isArray(value) ? value[0] : value
            setFilter((p) => ({ ...p, severity_min: v > 0 ? v : null }))
          }}
        />
      </Field>
    </FieldGroup>
  )
}

const TEXT_LISTS: { field: ListField; label: string; placeholder: string }[] = [
  { field: "tags", label: "Tags", placeholder: "climate change, elections" },
  { field: "entity", label: "Entities", placeholder: "people, orgs, places" },
  { field: "ticker", label: "Tickers", placeholder: "AAPL, VOD.L" },
  {
    field: "event_kind",
    label: "Event kinds",
    placeholder: "earthquake, wildfire",
  },
  {
    field: "exclude_category",
    label: "Exclude categories",
    placeholder: "sport",
  },
]

function TextListFields({
  filter,
  setFilter,
}: Pick<FilterSidebarProps, "filter" | "setFilter">) {
  return (
    <FieldGroup>
      {TEXT_LISTS.map(({ field, label, placeholder }) => (
        <TextListField
          key={field}
          label={label}
          placeholder={placeholder}
          values={filter[field] ?? []}
          onChange={(values) =>
            setFilter((p) => cleanFilter({ ...p, [field]: values }))
          }
        />
      ))}
    </FieldGroup>
  )
}

function TextListField({
  label,
  placeholder,
  values,
  onChange,
}: {
  label: string
  placeholder: string
  values: string[]
  onChange: (values: string[]) => void
}) {
  const [text, setText] = useState(values.join(", "))
  const [synced, setSynced] = useState(values)
  if (synced !== values) {
    setSynced(values)
    setText(values.join(", "))
  }
  const id = `text-${label.replace(/\W/g, "-")}`
  const commit = () =>
    onChange(
      text
        .split(",")
        .map((v) => v.trim())
        .filter(Boolean)
    )
  return (
    <Field>
      <FieldLabel htmlFor={id}>{label}</FieldLabel>
      <Input
        id={id}
        placeholder={placeholder}
        value={text}
        onChange={(event) => setText(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") commit()
        }}
      />
    </Field>
  )
}

function FilterJsonDialog({ filter }: { filter: Filter }) {
  const json = JSON.stringify(cleanFilter(filter), null, 2)
  return (
    <Dialog>
      <DialogTrigger render={<Button variant="outline" size="sm" />}>
        <BracesIcon data-icon="inline-start" />
        Show as JSON
      </DialogTrigger>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Current filter</DialogTitle>
          <DialogDescription>
            The same JSON works as a <code>POST /v1/items/search</code> body and
            as a WebSocket subscription filter.
          </DialogDescription>
        </DialogHeader>
        <pre
          className="max-h-96 overflow-auto rounded-lg bg-muted p-3 font-mono text-xs"
          data-testid="filter-json"
        >
          {json}
        </pre>
        <Button
          variant="secondary"
          onClick={() => {
            void navigator.clipboard
              .writeText(json)
              .then(() => toast.success("Filter copied"))
          }}
        >
          <CopyIcon data-icon="inline-start" />
          Copy
        </Button>
      </DialogContent>
    </Dialog>
  )
}
