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
