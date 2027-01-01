import { expect, test } from "@playwright/test"

test("map renders, a filter applies to REST and WebSocket, and a live item appears", async ({
  page,
}) => {
  // Proxy the real WebSocket; record client frames and the server's replies.
  const clientFrames: Record<string, unknown>[] = []
  const serverFrames: Record<string, unknown>[] = []
  const bridge: { inject?: (frame: unknown) => void } = {}
  await page.routeWebSocket(/\/v1\/ws/, (ws) => {
    const server = ws.connectToServer()
    ws.onMessage((message) => {
      clientFrames.push(JSON.parse(String(message)))
      server.send(message)
    })
    server.onMessage((message) => {
      serverFrames.push(JSON.parse(String(message)))
      ws.send(message)
    })
    bridge.inject = (frame) => ws.send(JSON.stringify(frame))
  })

  await page.goto("/")

  // Map renders with items from /v1/geo/items.
  const map = page.getByTestId("news-map")
  await expect(map.locator("canvas.maplibregl-canvas")).toBeVisible()
  await expect
    .poll(async () => Number(await map.getAttribute("data-features")), {
      timeout: 20_000,
    })
    .toBeGreaterThan(0)
  await expect(page.getByTestId("connection-state")).toHaveAttribute(
    "data-state",
    "open"
  )
  await expect(page.getByTestId("feed-item").first()).toBeVisible()

  // Apply a filter: URL, REST feed and WebSocket subscription all follow.
  const restResponse = page.waitForResponse(
    (r) =>
      r.url().includes("/v1/items?") && r.url().includes("continent=europe")
  )
  await page.getByRole("button", { name: "Europe", exact: true }).click()
  await expect(page).toHaveURL(/continent=europe/)
  expect((await restResponse).ok()).toBe(true)
  await expect
    .poll(() =>
      clientFrames.some(
        (f) =>
          f.op === "subscribe" &&
          f.id === "feed" &&
          JSON.stringify(f.filter).includes("europe")
      )
    )
    .toBe(true)
  await expect
    .poll(
      () =>
        serverFrames.filter((f) => f.op === "subscribed" && f.id === "feed")
          .length
    )
    .toBeGreaterThanOrEqual(2)

  // A live item arrives on the subscription and is rendered as live.
  const id = "01ZZZZZZZZZZZZZZZZZZZZZZZZ"
  expect(bridge.inject).toBeDefined()
  bridge.inject?.({
    v: 1,
    op: "item",
    sub: ["feed"],
    data: {
      id,
      item_type: "news",
      title: "Playwright live item: Europe filter",
      source: { id: "e2e", name: "E2E", reliability_tier: 1 },
      published_at: new Date().toISOString(),
      ingested_at: new Date().toISOString(),
      updated_at: new Date().toISOString(),
      language: "en",
      importance: 0.9,
      region: { continent: "europe", country: "FR" },
      geo: { lat: 48.85, lon: 2.35 },
      geo_precision: "city",
    },
  })
  const live = page
    .getByTestId("feed-item-live")
    .filter({ hasText: "Playwright live item" })
  await expect(live).toBeVisible()
  await expect(page.getByTestId("live-count")).not.toHaveText("0 live")
})

test("layer panel is built from /v1/layers and layers update live", async ({
  page,
}) => {
  const clientFrames: Record<string, unknown>[] = []
  const bridge: { inject?: (frame: unknown) => void } = {}
  await page.routeWebSocket(/\/v1\/ws/, (ws) => {
    const server = ws.connectToServer()
    ws.onMessage((message) => {
      clientFrames.push(JSON.parse(String(message)))
      server.send(message)
    })
    server.onMessage((message) => ws.send(message))
    bridge.inject = (frame) => ws.send(JSON.stringify(frame))
  })
  const layersResponse = page.waitForResponse((r) =>
    r.url().endsWith("/v1/layers")
  )
  await page.goto("/")
  const layers = (await (await layersResponse).json()) as {
    layers: { id: string; name: string; default_on: boolean }[]
  }
  expect(layers.layers.length).toBeGreaterThan(0)

  // Every layer from the API has a toggle.
  const panel = page.getByTestId("layer-panel")
  for (const layer of layers.layers) {
    await expect(panel.getByLabel(`Show ${layer.name}`)).toBeVisible()
  }

  // Turning a layer on fetches its GeoJSON and subscribes to it over WebSocket.
  const off = layers.layers.find((l) => !l.default_on)
  expect(off).toBeDefined()
  if (!off) return
  const geojson = page.waitForResponse((r) =>
    r.url().includes(`/v1/layers/${off.id}`)
  )
  await panel.getByLabel(`Show ${off.name}`).click()
  expect((await geojson).ok()).toBe(true)
  await expect(page).toHaveURL(new RegExp(`layers=[^&]*${off.id}`))
  await expect
    .poll(() =>
      clientFrames.some(
        (f) =>
          f.op === "subscribe" &&
          f.id === `layer:${off.id}` &&
          JSON.stringify(f.filter).includes(off.id)
      )
    )
    .toBe(true)

  // A live event on the layer's subscription is added to the layer.
  const count = page.getByTestId(`layer-count-${off.id}`)
  await expect(count).not.toHaveText("…")
  const before = Number(await count.getAttribute("data-count"))
  const now = new Date().toISOString()
  bridge.inject?.({
    v: 1,
    op: "item",
    sub: [`layer:${off.id}`],
    data: {
      id: "01ZZZZZZZZZZZZZZZZZZZZZZZY",
      item_type: "event",
      title: "Playwright live event",
      source: { id: "e2e", name: "E2E", reliability_tier: 1 },
      published_at: now,
      ingested_at: now,
      updated_at: now,
      language: "en",
      translations: [],
      tags: [],
      region: {},
      geo: { lat: 10, lon: 10 },
      entities: { people: [], orgs: [], places: [], tickers: [] },
      importance: 0.5,
      classification: {},
      event: {
        kind: "flight",
        severity: 0.9,
        status: "active",
        ends_at: new Date(Date.now() + 3_600_000).toISOString(),
      },
    },
  })
  await expect(count).toHaveAttribute("data-count", String(before + 1))
})

test("markets tab shows exchange states and live quotes", async ({ page }) => {
  const clientFrames: Record<string, unknown>[] = []
  const bridge: { inject?: (frame: unknown) => void } = {}
  await page.routeWebSocket(/\/v1\/ws/, (ws) => {
    const server = ws.connectToServer()
    ws.onMessage((message) => {
      clientFrames.push(JSON.parse(String(message)))
      server.send(message)
    })
    server.onMessage((message) => ws.send(message))
    bridge.inject = (frame) => ws.send(JSON.stringify(frame))
  })
  await page.goto("/")
  await page.getByRole("tab", { name: "Markets" }).click()
  const panel = page.getByTestId("markets-panel")
  await expect(panel.getByTestId("exchange-states")).toContainText("CRYPTO")

  // The panel subscribes to the market types; injected updates replace the shown price.
  await expect
    .poll(() =>
      clientFrames.some(
        (f) =>
          f.op === "subscribe" &&
          f.id === "markets" &&
          JSON.stringify(f.filter).includes("crypto")
      )
    )
    .toBe(true)
  bridge.inject?.({
    v: 1,
    op: "update",
    sub: ["markets"],
    data: {
      kind: "crypto",
      symbol: "E2ETEST",
      name: "Playwright coin",
      price: 1234.5,
      change_pct: 2.5,
      ts: new Date().toISOString(),
      source: "e2e",
    },
  })
  const row = panel.locator('[data-testid="quote-row"][data-symbol="E2ETEST"]')
  await expect(row).toHaveAttribute("data-price", "1234.5")
  await expect(row).toContainText("Playwright coin")
})

test("storage tab shows the database size and retention per data type", async ({
  page,
}) => {
  await page.goto("/")
  await page.getByRole("tab", { name: "Storage" }).click()
  await expect(page.getByRole("cell", { name: "News items" })).toBeVisible()
  await expect(page.getByRole("cell", { name: "Flights" })).toBeVisible()
  await expect(
    page.getByRole("link", { name: "Change retention" })
  ).toHaveAttribute("href", "/admin")
})

test("admin page previews and saves retention settings", async ({ page }) => {
  await page.goto("/admin")
  await expect(
    page.getByRole("heading", { name: "Data retention" })
  ).toBeVisible()
  // Settings come from the loopback admin API (intel-worker, 127.0.0.1:9190).
  // Its first answer measures every table, which takes seconds on a busy machine.
  await expect(page.getByText("News items").first()).toBeVisible({
    timeout: 15_000,
  })
  const news = page.getByRole("slider", { name: "News items retention" })
  await expect(news).toBeVisible()
  // Editing enables Save; Discard restores the stored settings.
  const save = page.getByRole("button", { name: "Save…" })
  await expect(save).toBeDisabled()
  await news.focus()
  await page.keyboard.press("ArrowLeft")
  await expect(save).toBeEnabled()
  await save.click()
  await expect(
    page.getByRole("dialog", { name: "Save retention settings?" })
  ).toBeVisible()
  await page.getByRole("button", { name: "Cancel" }).click()
  await page.getByRole("button", { name: "Discard" }).click()
  await expect(save).toBeDisabled()
})

test("typing a keyword filters the feed, the map and live items", async ({
  page,
}) => {
  const clientFrames: Record<string, unknown>[] = []
  const serverFrames: Record<string, unknown>[] = []
  await page.routeWebSocket(/\/v1\/ws/, (ws) => {
    const server = ws.connectToServer()
    ws.onMessage((message) => {
      clientFrames.push(JSON.parse(String(message)))
      server.send(message)
    })
    server.onMessage((message) => {
      serverFrames.push(JSON.parse(String(message)))
      ws.send(message)
    })
  })
  await page.goto("/")
  await expect(page.getByTestId("feed-item").first()).toBeVisible()

  // No Enter: the search runs when typing pauses.
  const items = page.waitForResponse(
    (r) => r.url().includes("/v1/items?") && r.url().includes("q=trump")
  )
  const points = page.waitForResponse(
    (r) => r.url().includes("/v1/geo/items?") && r.url().includes("q=trump")
  )
  await page
    .getByLabel("Full-text search")
    .pressSequentially("trump", { delay: 50 })
  expect((await items).ok()).toBe(true)
  expect((await points).ok()).toBe(true)
  await expect(page).toHaveURL(/[?&]q=trump/)

  // The live subscription carries the keyword too, and the server accepts it.
  const searchSub = () =>
    clientFrames.findLastIndex(
      (f) =>
        f.op === "subscribe" &&
        f.id === "feed" &&
        (f.filter as { q?: string }).q === "trump"
    )
  await expect.poll(searchSub).toBeGreaterThanOrEqual(0)
  await expect
    .poll(
      () =>
        serverFrames.filter((f) => f.op === "subscribed" && f.id === "feed")
          .length
    )
    .toBeGreaterThanOrEqual(2)
  expect(
    serverFrames.filter((f) => f.op === "error" && f.id === "feed")
  ).toEqual([])

  await page.getByLabel("Clear search").click()
  await expect(page).not.toHaveURL(/q=trump/)
  await expect(page.getByLabel("Full-text search")).toHaveValue("")
})

test("light and dark themes switch the page and the map, and are remembered", async ({
  page,
}) => {
  await page.goto("/")
  const html = page.locator("html")
  const map = page.getByTestId("news-map")
  await expect(html).toHaveClass(/dark/)
  await expect
    .poll(async () => Number(await map.getAttribute("data-features")))
    .toBeGreaterThan(0)

  const errors: string[] = []
  page.on("pageerror", (error) => errors.push(String(error)))
  const lightStyle = page.waitForResponse((r) =>
    r.url().endsWith("/styles/positron")
  )
  await page.getByLabel("Change theme").click()
  await page.getByRole("menuitemradio", { name: "Light" }).click()
  await expect(html).toHaveClass(/light/)
  await expect(html).not.toHaveClass(/dark/)
  expect((await lightStyle).ok()).toBe(true)

  await page.reload()
  await expect(html).toHaveClass(/light/)

  // "System" follows the device, also while the page is open.
  await page.emulateMedia({ colorScheme: "dark" })
  await page.getByLabel("Change theme").click()
  await page.getByRole("menuitemradio", { name: "System" }).click()
  await expect(html).toHaveClass(/dark/)
  await page.emulateMedia({ colorScheme: "light" })
  await expect(html).toHaveClass(/light/)
  expect(errors).toEqual([])
})

for (const [name, width, height] of [
  ["phone", 375, 740],
  ["tablet", 820, 1100],
  ["laptop", 1100, 760],
] as const) {
  test(`fits a ${name} screen`, async ({ page }) => {
    await page.setViewportSize({ width, height })
    const overflow = () =>
      page.evaluate(
        () => document.documentElement.scrollWidth - window.innerWidth
      )
    await page.goto("/")
    await expect(page.getByTestId("news-map")).toBeVisible()
    await expect(page.getByLabel("Full-text search")).toBeInViewport()
    await expect(page.getByTestId("connection-state")).toBeInViewport()
    expect(await overflow()).toBeLessThanOrEqual(0)

    // The feed has its own column on a laptop and is a tab below that.
    if (width < 1024) await page.getByRole("tab", { name: "Live feed" }).click()
    await expect(page.getByTestId("feed-list")).toBeInViewport()
    // Nothing (such as the map's buttons) lies on top of the feed's own controls.
    await page.getByRole("button", { name: "Pause" }).click()
    await expect(page.getByRole("button", { name: "Resume" })).toBeVisible()

    for (const tab of ["Markets", "System health", "API playground"]) {
      await page.getByRole("tab", { name: tab }).click()
      await expect(page.getByRole("tab", { name: tab })).toBeInViewport()
      expect(await overflow()).toBeLessThanOrEqual(0)
    }

    // Filters slide in over the page and still work.
    await page.getByRole("button", { name: "Toggle Sidebar" }).click()
    await page.getByRole("checkbox", { name: /^news/ }).first().click()
    await expect(page).toHaveURL(/type=news/)
  })
}

test("search engines and link previews get a description, icons and an image", async ({
  page,
  request,
}) => {
  await page.goto("/")
  await expect(page).toHaveTitle(/^Wireroom: /)
  await expect(page.locator('meta[name="description"]')).toHaveAttribute(
    "content",
    /.{50,160}/
  )
  const canonical = page.locator('link[rel="canonical"]')
  await expect(canonical).toHaveAttribute("href", /^https:\/\/[^%]+\/$/)
  // Real files, not the app page that unknown paths fall back to.
  for (const [path, type] of [
    ["/favicon.ico", "image/"],
    ["/favicon.svg", "image/svg+xml"],
    ["/apple-touch-icon.png", "image/png"],
    ["/icon-maskable-512.png", "image/png"],
    ["/og.png", "image/png"],
    ["/manifest.json", "application/json"],
    ["/robots.txt", "text/plain"],
  ]) {
    const response = await request.get(path)
    expect(response.headers()["content-type"], path).toContain(type)
  }
})
