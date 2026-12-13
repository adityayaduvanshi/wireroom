import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { WireroomSocket } from "@/lib/ws"

/** Minimal in-memory WebSocket double. */
class FakeSocket {
  static instances: FakeSocket[] = []
  readyState = 0
  sent: unknown[] = []
  onopen: (() => void) | null = null
  onmessage: ((e: { data: string }) => void) | null = null
  onclose: (() => void) | null = null
  onerror: (() => void) | null = null
  readonly url: string
  constructor(url: string) {
    this.url = url
    FakeSocket.instances.push(this)
  }
  send(text: string) {
    this.sent.push(JSON.parse(text))
  }
  close() {
    this.readyState = 3
    this.onclose?.()
  }
  open() {
    this.readyState = 1
    this.onopen?.()
  }
  receive(value: unknown) {
    this.onmessage?.({ data: JSON.stringify(value) })
  }
}

function item(id: string) {
  return {
    id,
    title: id,
    item_type: "news",
    source: { id: "s", name: "s", reliability_tier: 2 },
  }
}

describe("WireroomSocket", () => {
  beforeEach(() => {
    vi.useFakeTimers()
    FakeSocket.instances = []
    vi.stubGlobal("WebSocket", { OPEN: 1 })
  })
  afterEach(() => {
    vi.useRealTimers()
    vi.unstubAllGlobals()
  })

  const make = () =>
    new WireroomSocket({
      url: "ws://test/v1/ws",
      minBackoffMs: 10,
      maxBackoffMs: 100,
      createSocket: (url) => new FakeSocket(url) as unknown as WebSocket,
    })

  it("subscribes on open and resubscribes with `since` after a reconnect", () => {
    const socket = make()
    const items: string[] = []
    socket.onItem(({ item }) => items.push(item.id))
    socket.subscribe("feed", { country: ["IN"] })
    socket.joinChannel("system")
    socket.start()
    const first = FakeSocket.instances[0]
    first.open()
    expect(first.sent).toEqual([
      { op: "subscribe", id: "feed", filter: { country: ["IN"] } },
      { op: "subscribe", id: "system", channel: "system" },
    ])
    first.receive({ v: 1, op: "item", sub: ["feed"], data: item("01B") })
    first.receive({ v: 1, op: "item", sub: ["feed"], data: item("01A") })
    expect(items).toEqual(["01B", "01A"])
    expect(socket.lastId).toBe("01B")

    first.close()
    expect(socket.state).toBe("reconnecting")
    vi.advanceTimersByTime(200)
    const second = FakeSocket.instances[1]
    second.open()
    expect(socket.state).toBe("open")
    expect(second.sent).toContainEqual({
      op: "subscribe",
      id: "feed",
      filter: { country: ["IN"] },
      since: "01B",
    })
    socket.stop()
  })

  it("honours the server's reconnect hint and counts dropped messages", () => {
    const socket = make()
    socket.start()
    const first = FakeSocket.instances[0]
    first.open()
    first.receive({ v: 1, op: "lag", dropped: 7 })
    expect(socket.droppedTotal).toBe(7)
    first.receive({ v: 1, op: "reconnect", after_ms: 2000 })
    first.close()
    vi.advanceTimersByTime(1999)
    expect(FakeSocket.instances).toHaveLength(1)
    vi.advanceTimersByTime(1)
    expect(FakeSocket.instances).toHaveLength(2)
    socket.stop()
  })

  it("replacing a filter unsubscribes then subscribes", () => {
    const socket = make()
    socket.subscribe("feed", { country: ["IN"] })
    socket.start()
    const ws = FakeSocket.instances[0]
    ws.open()
    socket.subscribe("feed", { country: ["GB"] })
    expect(ws.sent.slice(-2)).toEqual([
      { op: "unsubscribe", id: "feed" },
      { op: "subscribe", id: "feed", filter: { country: ["GB"] } },
    ])
    socket.stop()
  })
})
