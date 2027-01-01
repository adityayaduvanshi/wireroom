import { ChevronDownIcon, ChevronUpIcon } from "lucide-react"
import { useCallback, useMemo, useState } from "react"

import { ApiPlayground } from "@/components/api-playground"
import { FilterSidebar } from "@/components/filter-sidebar"
import { ItemDrawer } from "@/components/item-drawer"
import { LayerPanel } from "@/components/layer-panel"
import { MarketsPanel } from "@/components/markets-panel"
import { LiveFeed } from "@/components/live-feed"
import { NewsMap } from "@/components/news-map"
import { StoragePanel } from "@/components/storage-panel"
import { SystemHealth } from "@/components/system-health"
import { TrendingPanel } from "@/components/trending-panel"
import { TopBar } from "@/components/top-bar"
import { Button } from "@/components/ui/button"
import { SidebarInset, SidebarProvider } from "@/components/ui/sidebar"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import {
  defaultLayerIds,
  useLayerDefs,
  useLayerViews,
} from "@/hooks/use-layers"
import { useLiveFeed } from "@/hooks/use-live-feed"
import { useMediaQuery } from "@/hooks/use-media-query"
import { useIsMobile } from "@/hooks/use-mobile"
import { useUrlFilter } from "@/hooks/use-url-filter"
import { feedFilter } from "@/lib/filter"
import type { Bounds } from "@/lib/presets"

const PANELS = [
  { id: "trending", label: "Trending" },
  { id: "markets", label: "Markets" },
  { id: "health", label: "System health" },
  { id: "storage", label: "Storage" },
  { id: "playground", label: "API playground" },
]
const MAP_TAB = { id: "map", label: "Map" }
const FEED_TAB = { id: "feed", label: "Live feed" }

/**
 * Three layouts from the same parts:
 * - wide (≥ 1024px): map over tabbed panels, live feed in its own column;
 * - medium: map over tabbed panels, the feed being the first tab;
 * - phone (< 768px): one view at a time, with the tabs as bottom navigation.
 */
export function App() {
  const { filter, view, setFilter, setView } = useUrlFilter()
  const shown = useMemo(() => feedFilter(filter), [filter])
  const feed = useLiveFeed(shown)
  const [selected, setSelected] = useState<string | null>(null)
  const [focus, setFocus] = useState<{ bounds: Bounds; nonce: number } | null>(
    null
  )
  const phone = useIsMobile()
  const wide = useMediaQuery("(min-width: 1024px)")
  const [roomy] = useState(
    () => window.matchMedia("(min-width: 1280px)").matches
  )
  const tabs = phone
    ? [MAP_TAB, FEED_TAB, ...PANELS]
    : wide
      ? PANELS
      : [FEED_TAB, ...PANELS]
  const [chosenPanel, setPanel] = useState<string | null>(null)
  // A tab that does not exist in this layout (or none chosen yet) means the first one.
  const panel = tabs.find((t) => t.id === chosenPanel)?.id ?? tabs[0].id
  const [panelOpen, setPanelOpen] = useState(true)
  const layerDefs = useLayerDefs()
  const defs = layerDefs.data?.layers
  const enabledLayers = view.layers ?? defaultLayerIds(defs ?? [])
  const layerViews = useLayerViews(defs ?? [], enabledLayers)
  const toggleLayer = useCallback(
    (id: string, on: boolean) =>
      setView({
        layers: on
          ? [...enabledLayers.filter((l) => l !== id), id]
          : enabledLayers.filter((l) => l !== id),
      }),
    [enabledLayers, setView]
  )

  const onViewport = useCallback(
    (bbox: Bounds) => setFilter((prev) => ({ ...prev, bbox })),
    [setFilter]
  )

  const liveFeed = <LiveFeed feed={feed} onSelect={setSelected} />
  const panels = (
    <>
      <TabsContent value="feed" className="h-full">
        {!wide && liveFeed}
      </TabsContent>
      <TabsContent value="trending">
        <TrendingPanel filter={filter} setFilter={setFilter} />
      </TabsContent>
      <TabsContent value="markets">
        <MarketsPanel />
      </TabsContent>
      <TabsContent value="health">
        <SystemHealth />
      </TabsContent>
      <TabsContent value="storage">
        <StoragePanel />
      </TabsContent>
      <TabsContent value="playground">
        <ApiPlayground filter={filter} />
      </TabsContent>
    </>
  )
  const mapCovered = phone && panel !== MAP_TAB.id

  return (
    <SidebarProvider defaultOpen={roomy}>
      <FilterSidebar
        filter={filter}
        setFilter={setFilter}
        view={view}
        setView={setView}
      />
      <SidebarInset className="h-svh min-w-0 overflow-hidden">
        <TopBar
          filter={filter}
          setFilter={setFilter}
          onRegion={(bounds) => setFocus({ bounds, nonce: Date.now() })}
        />
        <div className="flex min-h-0 flex-1">
          <Tabs
            value={panel}
            onValueChange={(value) => {
              setPanel(String(value))
              setPanelOpen(true)
            }}
            className="flex min-h-0 min-w-0 flex-1 flex-col gap-0"
          >
            <div className="relative min-h-0 flex-1">
              {/* On phones the panels cover the map, which keeps its size, position and data. */}
              <div className="isolate size-full" inert={mapCovered}>
                <NewsMap
                  filter={shown}
                  followMap={view.follow_map}
                  onViewport={onViewport}
                  onSelect={setSelected}
                  focus={focus}
                  live={feed.entries}
                  layers={layerViews}
                />
                <div className="pointer-events-none absolute top-12 bottom-10 left-3 flex max-w-[calc(100%-1.5rem)] flex-col justify-end *:pointer-events-auto">
                  <LayerPanel
                    defs={defs}
                    enabled={enabledLayers}
                    views={layerViews}
                    onToggle={toggleLayer}
                    defaultOpen={roomy}
                  />
                </div>
              </div>
              {mapCovered && (
                <div className="absolute inset-0 overflow-auto bg-background">
                  {panels}
                </div>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-2 border-t px-2 py-1 max-md:pb-[max(0.25rem,env(safe-area-inset-bottom))]">
              <div className="min-w-0 flex-1 overflow-x-auto">
                <TabsList className="max-md:group-data-horizontal/tabs:h-11">
                  {tabs.map((tab) => (
                    <TabsTrigger
                      key={tab.id}
                      value={tab.id}
                      className="max-md:px-3"
                    >
                      {tab.label}
                    </TabsTrigger>
                  ))}
                </TabsList>
              </div>
              {!phone && (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={panelOpen ? "Collapse panel" : "Expand panel"}
                  onClick={() => setPanelOpen((open) => !open)}
                >
                  {panelOpen ? <ChevronDownIcon /> : <ChevronUpIcon />}
                </Button>
              )}
            </div>
            {!phone && panelOpen && (
              <div className="h-[45svh] shrink-0 overflow-auto lg:h-[38svh]">
                {panels}
              </div>
            )}
          </Tabs>
          {wide && (
            <aside className="flex w-80 shrink-0 flex-col border-l xl:w-96">
              {liveFeed}
            </aside>
          )}
        </div>
      </SidebarInset>
      <ItemDrawer id={selected} onClose={() => setSelected(null)} />
    </SidebarProvider>
  )
}

export default App
