import type { Filter, Item } from "@/lib/filter"

export type ConnectionState = "connecting" | "open" | "reconnecting" | "closed"

/** A frame as logged in the playground. */
export type FrameLogEntry = { dir: "in" | "out"; at: number; text: string }

type Subscription =
  { id: string; filter: Filter } | { id: string; channel: string }

type Listener<T> = (value: T) => void

export type WireroomSocketOptions = {
  url: string
  /** Heartbeat interval (ms); the server also pings, this keeps proxies and the idle timer happy. */
  heartbeatMs?: number
  /** Reconnect backoff bounds (ms). */
  minBackoffMs?: number
  maxBackoffMs?: number
  /** Injected for tests. */
  createSocket?: (url: string) => WebSocket
}

/**
 * One WebSocket connection to `/v1/ws` with:
 * - auto-reconnect (exponential backoff + full jitter, server `reconnect` hints honoured),
 * - re-subscription after reconnect with `since` = last received item id (gap-free catch-up),
 * - an application heartbeat (`ping`),
 * - listeners for items, connection state, lag and a raw frame log.
 */
export class WireroomSocket {
  private socket: WebSocket | null = null
  private readonly subs = new Map<string, Subscription>()
  private lastItemId: string | null = null
  private attempt = 0
  private stopped = false
  private heartbeat: ReturnType<typeof setInterval> | undefined
  private retry: ReturnType<typeof setTimeout> | undefined
  private nextDelayHint: number | null = null

  state: ConnectionState = "connecting"
  droppedTotal = 0

  private readonly itemListeners = new Set<
    Listener<{ subs: string[]; item: Item }>
  >()
  private readonly stateListeners = new Set<Listener<ConnectionState>>()
  private readonly frameListeners = new Set<Listener<FrameLogEntry>>()
  private readonly messageListeners = new Set<
    Listener<Record<string, unknown>>
  >()

  private readonly options: WireroomSocketOptions

  constructor(options: WireroomSocketOptions) {
    this.options = options
  }

  start(): void {
    this.stopped = false
    this.open()
  }

  stop(): void {
    this.stopped = true
    clearInterval(this.heartbeat)
    clearTimeout(this.retry)
    this.socket?.close(1000, "client closing")
    this.socket = null
    this.setState("closed")
  }

  /** Adds or replaces a filter subscription. Replacing re-subscribes (without `since`). */
  subscribe(id: string, filter: Filter): void {
    const previous = this.subs.get(id)
    this.subs.set(id, { id, filter })
    if (this.state !== "open") return
    if (previous) this.sendJson({ op: "unsubscribe", id })
    this.sendJson({ op: "subscribe", id, filter })
  }

  /** Joins a named channel (e.g. `system`); re-joined after reconnects. */
  joinChannel(channel: string): void {
    if (this.subs.has(channel)) return
    this.subs.set(channel, { id: channel, channel })
    if (this.state === "open")
      this.sendJson({ op: "subscribe", id: channel, channel })
  }

  unsubscribe(id: string): void {
    if (this.subs.delete(id) && this.state === "open")
      this.sendJson({ op: "unsubscribe", id })
  }

  /** Sends any frame (API playground). */
  sendRaw(text: string): void {
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) return
    this.socket.send(text)
    this.emitFrame("out", text)
  }

  onItem(listener: Listener<{ subs: string[]; item: Item }>): () => void {
    this.itemListeners.add(listener)
    return () => this.itemListeners.delete(listener)
  }

  onState(listener: Listener<ConnectionState>): () => void {
    this.stateListeners.add(listener)
    return () => this.stateListeners.delete(listener)
  }

  onFrame(listener: Listener<FrameLogEntry>): () => void {
    this.frameListeners.add(listener)
    return () => this.frameListeners.delete(listener)
  }

  /** Every parsed server message (system channel, errors, lag, ...). */
  onMessage(listener: Listener<Record<string, unknown>>): () => void {
    this.messageListeners.add(listener)
    return () => this.messageListeners.delete(listener)
  }

  get lastId(): string | null {
    return this.lastItemId
  }

  private open(): void {
    const create =
      this.options.createSocket ?? ((url: string) => new WebSocket(url))
    let socket: WebSocket
    try {
      socket = create(this.options.url)
    } catch {
      this.scheduleReconnect()
      return
    }
    this.socket = socket
    this.setState(this.attempt === 0 ? "connecting" : "reconnecting")
    socket.onopen = () => {
      this.attempt = 0
      this.setState("open")
      for (const sub of this.subs.values()) {
        if ("channel" in sub) {
          this.sendJson({ op: "subscribe", id: sub.id, channel: sub.channel })
          continue
        }
        // Resume from the newest item seen: the server replays what was missed, then goes live.
        const since = this.lastItemId ?? undefined
        this.sendJson({
          op: "subscribe",
          id: sub.id,
          filter: sub.filter,
          ...(since && { since }),
        })
      }
      clearInterval(this.heartbeat)
      this.heartbeat = setInterval(
        () => this.sendJson({ op: "ping", ts: Date.now() }),
        this.options.heartbeatMs ?? 15_000
      )
    }
    socket.onmessage = (event) => this.handle(String(event.data))
    socket.onclose = () => {
      clearInterval(this.heartbeat)
      if (this.socket === socket) this.socket = null
      if (!this.stopped) this.scheduleReconnect()
    }
    socket.onerror = () => socket.close()
  }

  private handle(text: string): void {
    this.emitFrame("in", text)
    let msg: Record<string, unknown>
    try {
      msg = JSON.parse(text) as Record<string, unknown>
    } catch {
      return
    }
    switch (msg.op) {
      case "item": {
        const item = msg.data as Item
        if (!this.lastItemId || item.id > this.lastItemId)
          this.lastItemId = item.id
        const subs = (msg.sub as string[] | undefined) ?? []
        for (const listener of this.itemListeners) listener({ subs, item })
        break
      }
      case "lag":
        this.droppedTotal += Number(msg.dropped ?? 0)
        break
      case "reconnect":
        this.nextDelayHint = Number(msg.after_ms ?? 1000)
        break
    }
    for (const listener of this.messageListeners) listener(msg)
  }

  private scheduleReconnect(): void {
    this.setState("reconnecting")
    const min = this.options.minBackoffMs ?? 500
    const max = this.options.maxBackoffMs ?? 30_000
    const exp = Math.min(max, min * 2 ** this.attempt)
    const delay = this.nextDelayHint ?? Math.round(Math.random() * exp) + min
    this.nextDelayHint = null
    this.attempt += 1
    clearTimeout(this.retry)
    this.retry = setTimeout(() => {
      if (!this.stopped) this.open()
    }, delay)
  }

  private sendJson(value: unknown): void {
    this.sendRaw(JSON.stringify(value))
  }

  private setState(state: ConnectionState): void {
    if (this.state === state) return
    this.state = state
    for (const listener of this.stateListeners) listener(state)
  }

  private emitFrame(dir: "in" | "out", text: string): void {
    if (this.frameListeners.size === 0) return
    const entry = { dir, at: Date.now(), text }
    for (const listener of this.frameListeners) listener(entry)
  }
}
