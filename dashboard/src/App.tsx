import { ChevronDownIcon, ChevronUpIcon } from "lucide-react"
import { useCallback, useState } from "react"

import { ApiPlayground } from "@/components/api-playground"
import { FilterSidebar } from "@/components/filter-sidebar"
import { ItemDrawer } from "@/components/item-drawer"
import { LiveFeed } from "@/components/live-feed"
import { NewsMap } from "@/components/news-map"
import { SystemHealth } from "@/components/system-health"
import { TrendingPanel } from "@/components/trending-panel"
import { TopBar } from "@/components/top-bar"
import { Button } from "@/components/ui/button"
import { SidebarInset, SidebarProvider } from "@/components/ui/sidebar"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useLiveFeed } from "@/hooks/use-live-feed"
import { useUrlFilter } from "@/hooks/use-url-filter"
import type { Bounds } from "@/lib/presets"

export function App() {
  const { filter, view, setFilter, setView } = useUrlFilter()
  const feed = useLiveFeed(filter)
  const [selected, setSelected] = useState<string | null>(null)
  const [focus, setFocus] = useState<{ bounds: Bounds; nonce: number } | null>(
    null
  )
  const [panel, setPanel] = useState<string>("trending")
  const [panelOpen, setPanelOpen] = useState(true)

  const onViewport = useCallback(
    (bbox: Bounds) => setFilter((prev) => ({ ...prev, bbox })),
    [setFilter]
  )

  return (
    <SidebarProvider>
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
          <div className="flex min-w-0 flex-1 flex-col">
            <div className="min-h-0 flex-1">
              <NewsMap
                filter={filter}
                followMap={view.follow_map}
                onViewport={onViewport}
                onSelect={setSelected}
                focus={focus}
                live={feed.entries}
              />
            </div>
            <Tabs
              value={panel}
              onValueChange={(value) => {
                setPanel(String(value))
                setPanelOpen(true)
              }}
              className="flex shrink-0 flex-col gap-0 border-t"
            >
              <div className="flex items-center gap-2 px-2 py-1">
                <TabsList>
                  <TabsTrigger value="trending">Trending</TabsTrigger>
                  <TabsTrigger value="health">System health</TabsTrigger>
                  <TabsTrigger value="playground">API playground</TabsTrigger>
                </TabsList>
                <Button
                  className="ml-auto"
                  variant="ghost"
                  size="icon-sm"
                  aria-label={panelOpen ? "Collapse panel" : "Expand panel"}
                  onClick={() => setPanelOpen((open) => !open)}
                >
                  {panelOpen ? <ChevronDownIcon /> : <ChevronUpIcon />}
                </Button>
              </div>
              {panelOpen && (
                <div className="h-[38vh] overflow-auto">
                  <TabsContent value="trending">
                    <TrendingPanel filter={filter} setFilter={setFilter} />
                  </TabsContent>
                  <TabsContent value="health">
                    <SystemHealth />
                  </TabsContent>
                  <TabsContent value="playground">
                    <ApiPlayground filter={filter} />
                  </TabsContent>
                </div>
              )}
            </Tabs>
          </div>
          <aside className="flex w-96 shrink-0 flex-col border-l">
            <LiveFeed feed={feed} onSelect={setSelected} />
          </aside>
        </div>
      </SidebarInset>
      <ItemDrawer id={selected} onClose={() => setSelected(null)} />
    </SidebarProvider>
  )
}

export default App
