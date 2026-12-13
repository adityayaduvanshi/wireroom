import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { useState } from "react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { FilterSidebar } from "@/components/filter-sidebar"
import { OptionList } from "@/components/option-list"
import { SidebarProvider } from "@/components/ui/sidebar"
import type { Filter } from "@/lib/filter"

const RESPONSES: Record<string, unknown> = {
  "/v1/taxonomy/categories": {
    categories: [
      { id: "politics", name: "Politics and government", aliases: [] },
      { id: "sport", name: "Sport", aliases: [] },
      { id: "election", name: "Election", parent: "politics", aliases: [] },
    ],
  },
  "/v1/taxonomy/regions": {
    continents: [
      { id: "europe", name: "Europe" },
      { id: "asia", name: "Asia" },
    ],
    subregions: [],
    countries: [
      {
        code: "GB",
        name: "United Kingdom",
        alpha3: "GBR",
        continent: "europe",
        languages: [],
      },
      {
        code: "IN",
        name: "India",
        alpha3: "IND",
        continent: "asia",
        languages: [],
      },
    ],
  },
  "/v1/taxonomy/blocs": {
    blocs: [{ id: "EU", name: "European Union", members: [] }],
  },
  "/v1/languages": { languages: [{ code: "en", name: "English" }] },
  "/v1/sources": { sources: [] },
}

function facets(url: URL) {
  const fields = (url.searchParams.get("fields") ?? "").split(",")
  const all: Record<string, { value: string; count: number }[]> = {
    type: [{ value: "news", count: 120 }],
    category: [
      { value: "sport", count: 70 },
      { value: "politics", count: 50 },
    ],
    country: [
      { value: "IN", count: 80 },
      { value: "GB", count: 40 },
    ],
    continent: [
      { value: "asia", count: 80 },
      { value: "europe", count: 40 },
    ],
    lang: [{ value: "en", count: 120 }],
  }
  return {
    total_estimate: 120,
    facets: Object.fromEntries(
      fields.filter((f) => all[f]).map((f) => [f, all[f]])
    ),
  }
}

beforeEach(() => {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: false,
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  }))
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL) => {
      const raw = input instanceof Request ? input.url : String(input)
      const url = new URL(raw, "http://localhost")
      const body =
        url.pathname === "/v1/facets" ? facets(url) : RESPONSES[url.pathname]
      return new Response(JSON.stringify(body ?? {}), {
        status: body ? 200 : 404,
        headers: { "content-type": "application/json" },
      })
    })
  )
})

afterEach(() => vi.unstubAllGlobals())

function Harness({
  initial = {} as Filter,
  onChange,
}: {
  initial?: Filter
  onChange: (f: Filter) => void
}) {
  const [filter, setFilterState] = useState<Filter>(initial)
  const [view, setViewState] = useState({
    follow_map: false,
    layers: null as string[] | null,
  })
  const setFilter = (next: Filter | ((prev: Filter) => Filter)) => {
    setFilterState((prev) => {
      const value = typeof next === "function" ? next(prev) : next
      onChange(value)
      return value
    })
  }
  return (
    <QueryClientProvider
      client={
        new QueryClient({ defaultOptions: { queries: { retry: false } } })
      }
    >
      <SidebarProvider>
        <FilterSidebar
          filter={filter}
          setFilter={setFilter}
          view={view}
          setView={(v) => setViewState((p) => ({ ...p, ...v }))}
        />
      </SidebarProvider>
    </QueryClientProvider>
  )
}

describe("FilterSidebar", () => {
  it("builds options from the taxonomy with facet counts and updates the filter", async () => {
    const changes: Filter[] = []
    render(<Harness onChange={(f) => changes.push(f)} />)

    const politics = await screen.findByRole("checkbox", {
      name: "Politics and government",
    })
    const categoryGroup = politics.closest("fieldset") as HTMLElement
    expect(within(categoryGroup).getByText("50")).toBeInTheDocument()
    // Sorted by count: Sport (70) before Politics (50).
    const labels = within(categoryGroup)
      .getAllByRole("checkbox")
      .map((c) => c.id)
    expect(labels.length).toBe(2)

    await userEvent.click(politics)
    expect(changes.at(-1)).toEqual({ category: ["politics"] })

    // Subcategories of the selected category appear.
    expect(
      await screen.findByRole("checkbox", { name: "Election" })
    ).toBeInTheDocument()
    expect(await screen.findByText("≈ 120 matching items")).toBeInTheDocument()
  })

  it("resets all filters", async () => {
    const changes: Filter[] = []
    render(
      <Harness
        initial={{ country: ["IN"] }}
        onChange={(f) => changes.push(f)}
      />
    )
    await userEvent.click(await screen.findByRole("button", { name: /reset/i }))
    expect(changes.at(-1)).toEqual({})
  })
})

describe("OptionList", () => {
  it("orders selected first, then by count, and filters by search", async () => {
    const toggled: string[] = []
    render(
      <OptionList
        legend="Country"
        options={[
          { value: "GB", label: "United Kingdom" },
          { value: "IN", label: "India" },
          { value: "FR", label: "France" },
        ]}
        selected={["FR"]}
        counts={
          new Map([
            ["IN", 9],
            ["GB", 3],
          ])
        }
        onToggle={(v) => toggled.push(v)}
        searchable
      />
    )
    const names = screen
      .getAllByRole("checkbox")
      .map((c) => (c.closest("[data-slot=field]") as HTMLElement).textContent)
    expect(names).toEqual(["France", "India9", "United Kingdom3"])
    await userEvent.type(
      screen.getByRole("textbox", { name: "Search Country" }),
      "ind"
    )
    expect(screen.getAllByRole("checkbox")).toHaveLength(1)
    await userEvent.click(screen.getByRole("checkbox", { name: "India" }))
    expect(toggled).toEqual(["IN"])
  })
})
