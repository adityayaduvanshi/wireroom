import { CopyIcon, PlayIcon, SendIcon } from "lucide-react"
import { useEffect, useRef, useState } from "react"
import { toast } from "sonner"

import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import { Field, FieldLabel } from "@/components/ui/field"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { useSocket } from "@/hooks/use-socket"
import { absoluteApiUrl, API_URL } from "@/lib/config"
import {
  type Filter,
  cleanFilter,
  filterToParams,
  liveFilter,
} from "@/lib/filter"
import type { FrameLogEntry } from "@/lib/ws"

const LOG_CAP = 300

/** Shows the exact REST/WS/SSE requests for the current filter and a raw WebSocket console. */
export function ApiPlayground({ filter }: { filter: Filter }) {
  const query = filterToParams(filter).toString()
  const restPath = `/v1/items${query ? `?${query}` : ""}`
  const restUrl = absoluteApiUrl(restPath)
  const liveQuery = filterToParams(liveFilter(filter)).toString()
  const sseUrl = absoluteApiUrl(`/v1/stream${liveQuery ? `?${liveQuery}` : ""}`)
  const searchBody = JSON.stringify(
    { filter: cleanFilter(filter), limit: 20 },
    null,
    2
  )
  const subscribe = JSON.stringify({
    op: "subscribe",
    id: "my-sub",
    filter: liveFilter(filter),
  })

  const snippets: { title: string; description: string; code: string }[] = [
    {
      title: "REST",
      description: "GET with query parameters",
      code: `curl -s '${restUrl}'`,
    },
    {
      title: "Search body",
      description: "POST /v1/items/search",
      code: `curl -s -X POST '${absoluteApiUrl("/v1/items/search")}' \\\n  -H 'content-type: application/json' \\\n  -d '${JSON.stringify({ filter: cleanFilter(filter), limit: 20 })}'`,
    },
    {
      title: "WebSocket",
      description: "Send after connecting to /v1/ws",
      code: subscribe,
    },
    {
      title: "SSE",
      description: "One-way stream (from / to do not apply live)",
      code: `curl -N '${sseUrl}'`,
    },
  ]

  return (
    <div
      className="grid grid-cols-1 gap-4 p-4 lg:grid-cols-2"
      data-testid="api-playground"
    >
      <div className="flex flex-col gap-4">
        {snippets.map((s) => (
          <Card key={s.title} size="sm">
            <CardHeader>
              <CardTitle>{s.title}</CardTitle>
              <CardDescription>{s.description}</CardDescription>
              <CardAction>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`Copy ${s.title}`}
                  onClick={() =>
                    void navigator.clipboard
                      .writeText(s.code)
                      .then(() => toast.success("Copied"))
                  }
                >
                  <CopyIcon />
                </Button>
              </CardAction>
            </CardHeader>
            <CardContent>
              <pre className="overflow-x-auto rounded-lg bg-muted p-2 font-mono text-xs break-all whitespace-pre-wrap">
                {s.code}
              </pre>
            </CardContent>
          </Card>
        ))}
        <RestRunner path={restPath} body={searchBody} />
      </div>
      <WsConsole initial={subscribe} />
    </div>
  )
}

function RestRunner({ path, body }: { path: string; body: string }) {
  const [result, setResult] = useState<{
    status: number
    ms: number
    text: string
  } | null>(null)
  const [running, setRunning] = useState(false)
  const run = async (method: "GET" | "POST") => {
    setRunning(true)
    const started = performance.now()
    try {
      const response =
        method === "GET"
          ? await fetch(`${API_URL}${path}`)
          : await fetch(`${API_URL}/v1/items/search`, {
              method: "POST",
              headers: { "content-type": "application/json" },
              body,
            })
      const text = await response.text()
      let pretty = text
      try {
        pretty = JSON.stringify(JSON.parse(text), null, 2)
      } catch {
        // not JSON
      }
      setResult({
        status: response.status,
        ms: Math.round(performance.now() - started),
        text: pretty,
      })
    } catch (error) {
      setResult({ status: 0, ms: 0, text: String(error) })
    } finally {
      setRunning(false)
    }
  }
  return (
    <Card size="sm">
      <CardHeader>
        <CardTitle>Run</CardTitle>
        <CardDescription>Raw response of the request above</CardDescription>
        <CardAction className="flex gap-2">
          <Button size="sm" onClick={() => void run("GET")} disabled={running}>
            {running ? (
              <Spinner data-icon="inline-start" />
            ) : (
              <PlayIcon data-icon="inline-start" />
            )}
            GET
          </Button>
          <Button
            size="sm"
            variant="outline"
            onClick={() => void run("POST")}
            disabled={running}
          >
            POST search
          </Button>
        </CardAction>
      </CardHeader>
      {result && (
        <CardContent className="flex flex-col gap-2">
          <div className="flex gap-2">
            <Badge
              variant={
                result.status >= 200 && result.status < 300
                  ? "secondary"
                  : "destructive"
              }
            >
              HTTP {result.status || "error"}
            </Badge>
            <Badge variant="outline">{result.ms} ms</Badge>
          </div>
          <pre
            className="max-h-80 overflow-auto rounded-lg bg-muted p-2 font-mono text-xs"
            data-testid="rest-response"
          >
            {result.text.length > 200_000
              ? `${result.text.slice(0, 200_000)}\n…`
              : result.text}
          </pre>
        </CardContent>
      )}
    </Card>
  )
}

function WsConsole({ initial }: { initial: string }) {
  const socket = useSocket()
  const [log, setLog] = useState<FrameLogEntry[]>([])
  const [recording, setRecording] = useState(true)
  const [message, setMessage] = useState('{"op":"list"}')
  const recordingRef = useRef(recording)
  useEffect(() => {
    recordingRef.current = recording
  }, [recording])

  useEffect(
    () =>
      socket.onFrame((entry) => {
        if (!recordingRef.current) return
        setLog((prev) => [entry, ...prev].slice(0, LOG_CAP))
      }),
    [socket]
  )

  return (
    <Card size="sm" className="min-h-0">
      <CardHeader>
        <CardTitle>WebSocket console</CardTitle>
        <CardDescription>
          Frames on the dashboard's own connection (newest first)
        </CardDescription>
        <CardAction>
          <Field orientation="horizontal">
            <Switch
              id="record-frames"
              checked={recording}
              onCheckedChange={setRecording}
            />
            <FieldLabel htmlFor="record-frames">Record</FieldLabel>
          </Field>
        </CardAction>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        <Textarea
          aria-label="Frame to send"
          className="font-mono text-xs"
          rows={3}
          value={message}
          onChange={(e) => setMessage(e.target.value)}
        />
        <div className="flex flex-wrap gap-2">
          <Button size="sm" onClick={() => socket.sendRaw(message)}>
            <SendIcon data-icon="inline-start" />
            Send
          </Button>
          <Button
            size="sm"
            variant="outline"
            onClick={() => setMessage(initial)}
          >
            Subscribe template
          </Button>
          <Button
            size="sm"
            variant="outline"
            onClick={() =>
              setMessage(JSON.stringify({ op: "ping", ts: Date.now() }))
            }
          >
            Ping
          </Button>
          <Button size="sm" variant="ghost" onClick={() => setLog([])}>
            Clear
          </Button>
        </div>
        <div
          className="max-h-96 overflow-auto rounded-lg bg-muted p-2 font-mono text-xs"
          data-testid="frame-log"
        >
          {log.map((entry, i) => (
            <div
              key={`${entry.at}-${i}`}
              className="flex gap-2 border-b border-border/50 py-1"
            >
              <Badge variant={entry.dir === "in" ? "secondary" : "outline"}>
                {entry.dir === "in" ? "←" : "→"}
              </Badge>
              <span className="break-all">
                {entry.text.length > 600
                  ? `${entry.text.slice(0, 600)}…`
                  : entry.text}
              </span>
            </div>
          ))}
          {log.length === 0 && (
            <span className="text-muted-foreground">No frames yet.</span>
          )}
        </div>
      </CardContent>
    </Card>
  )
}
