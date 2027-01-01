/**
 * Client of the internal admin API (`wireroom-intel-worker`, `admin.listen`). It is not part of
 * the public OpenAPI document, so its types are declared here.
 */
import { ADMIN_URL } from "@/lib/config"
import type { Keep, RetentionTarget, TargetBounds } from "@/lib/retention"

export type Policies = Record<RetentionTarget, Keep>

export interface RetentionSettings {
  policies: Policies
  paused: boolean
  quota_bytes: number | null
  pressure_pct: number
}

export interface TargetView {
  target: RetentionTarget
  label: string
  description: string
  bounds: TargetBounds
  rows: number
  bytes: number
  rows_per_day: number
  growth_bytes_per_day: number
}

export interface RunRecord {
  started_at: string
  finished_at: string
  trigger: "schedule" | "manual"
  paused: boolean
  pressure: boolean
  db_bytes: number
  deleted: Record<string, number>
  error: string | null
}

export interface SettingsChange {
  at: string
  field: string
  old_value: string | null
  new_value: string | null
  client: string | null
}

export interface RetentionPreset {
  id: string
  name: string
  description: string
  policies: Policies
}

export interface AdminView {
  settings: RetentionSettings
  defaults: RetentionSettings
  effective: Policies
  pressure: boolean
  targets: TargetView[]
  presets: RetentionPreset[]
  storage: {
    db_bytes: number
    quota_bytes: number | null
    used_pct: number | null
    tables: { name: string; bytes: number }[]
  }
  runs: RunRecord[]
  changes: SettingsChange[]
}

export interface TargetPreview {
  target: RetentionTarget
  keep_secs: Keep
  expired_rows: number
  expired_bytes: number
  steady_state_bytes: number | null
}

export interface Preview {
  pressure: boolean
  paused: boolean
  db_bytes: number
  quota_bytes: number | null
  other_bytes: number
  /** Kept-forever targets are counted with a year's growth. */
  projected_bytes: number
  unbounded: RetentionTarget[]
  targets: TargetPreview[]
}

export interface AdminIssue {
  field: string
  problem: string
}

/** A failed admin request (problem+json). */
export class AdminError extends Error {
  readonly status: number
  readonly issues: AdminIssue[]

  constructor(message: string, status: number, issues: AdminIssue[] = []) {
    super(message)
    this.name = "AdminError"
    this.status = status
    this.issues = issues
  }
}

async function call<T>(
  method: "GET" | "PUT" | "POST",
  path: string,
  body?: unknown,
  signal?: AbortSignal
): Promise<T> {
  let response: Response
  try {
    response = await fetch(`${ADMIN_URL}${path}`, {
      method,
      signal,
      headers:
        body === undefined
          ? { accept: "application/json" }
          : { accept: "application/json", "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
  } catch (e) {
    if (e instanceof DOMException && e.name === "AbortError") throw e
    throw new AdminError(`Admin API not reachable at ${ADMIN_URL}`, 0)
  }
  if (!response.ok) {
    const problem = (await response.json().catch(() => ({}))) as {
      title?: string
      detail?: string
      errors?: AdminIssue[]
    }
    throw new AdminError(
      problem.detail ?? problem.title ?? `HTTP ${response.status}`,
      response.status,
      problem.errors ?? []
    )
  }
  return (await response.json()) as T
}

export const adminApi = {
  view: (signal?: AbortSignal) =>
    call<AdminView>("GET", "/admin/retention", undefined, signal),
  save: (settings: RetentionSettings) =>
    call<AdminView>("PUT", "/admin/retention", settings),
  preview: (settings: RetentionSettings, signal?: AbortSignal) =>
    call<Preview>("POST", "/admin/retention/preview", settings, signal),
  run: () => call<RunRecord>("POST", "/admin/retention/run", {}),
}

/** Rows removed by a run (excluding the counters it added). */
export function runRemoved(run: RunRecord): number {
  return Object.entries(run.deleted)
    .filter(([k]) => k !== "stats_items_counted")
    .reduce((sum, [, v]) => sum + v, 0)
}
