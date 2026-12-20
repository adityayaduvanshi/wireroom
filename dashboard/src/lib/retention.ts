/** Data-retention helpers shared by the admin page and the public storage panel. */

export const RETENTION_TARGETS = [
  "news",
  "flights",
  "events",
  "quote_ticks",
  "candles",
  "dedupe_keys",
  "outbox",
  "daily_stats",
] as const

export type RetentionTarget = (typeof RETENTION_TARGETS)[number]

/** Seconds, or `null` = keep forever. */
export type Keep = number | null

export interface TargetBounds {
  min_secs: number
  max_secs: number
  forever_allowed: boolean
}

const MINUTE = 60
const HOUR = 3_600
const DAY = 86_400

/** Values offered by the retention sliders (shortest to longest). */
export const KEEP_STEPS: readonly number[] = [
  10 * MINUTE,
  15 * MINUTE,
  30 * MINUTE,
  HOUR,
  2 * HOUR,
  6 * HOUR,
  12 * HOUR,
  DAY,
  2 * DAY,
  3 * DAY,
  7 * DAY,
  14 * DAY,
  30 * DAY,
  60 * DAY,
  90 * DAY,
  180 * DAY,
  365 * DAY,
  730 * DAY,
  3_650 * DAY,
]

/**
 * Slider stops for a target: the standard steps within its bounds, the current value (if it is
 * not a standard step) and, last, "forever" when allowed.
 */
export function keepSteps(bounds: TargetBounds, current: Keep): Keep[] {
  const steps = new Set(
    KEEP_STEPS.filter((s) => s >= bounds.min_secs && s <= bounds.max_secs)
  )
  if (
    current !== null &&
    current >= bounds.min_secs &&
    current <= bounds.max_secs
  ) {
    steps.add(current)
  }
  const sorted: Keep[] = [...steps].sort((a, b) => a - b)
  if (bounds.forever_allowed) sorted.push(null)
  return sorted
}

/** Index of `keep` in `steps` (nearest finite step if absent). */
export function stepIndex(steps: Keep[], keep: Keep): number {
  const exact = steps.indexOf(keep)
  if (exact >= 0) return exact
  if (keep === null) return steps.length - 1
  let best = 0
  steps.forEach((s, i) => {
    const bestStep = steps[best]
    if (
      s !== null &&
      (bestStep === null || Math.abs(s - keep) < Math.abs(bestStep - keep))
    ) {
      best = i
    }
  })
  return best
}

/** `30m`, `6h`, `2d`, `1d 12h`, `1y`, `forever`. */
export function formatKeep(keep: Keep): string {
  if (keep === null) return "forever"
  if (keep === 0) return "0s"
  if (keep % (365 * DAY) === 0) return `${keep / (365 * DAY)}y`
  const parts: string[] = []
  let rest = keep
  for (const [unit, suffix] of [
    [DAY, "d"],
    [HOUR, "h"],
    [MINUTE, "m"],
    [1, "s"],
  ] as const) {
    if (rest >= unit) {
      parts.push(`${Math.floor(rest / unit)}${suffix}`)
      rest %= unit
    }
    if (parts.length === 2) break
  }
  return parts.join(" ")
}

const UNITS = ["B", "KB", "MB", "GB", "TB"] as const

/** Binary-scaled byte size: `512 B`, `1.4 MB`, `230 MB`. */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined) return "—"
  let value = bytes
  let unit = 0
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024
    unit += 1
  }
  const digits = unit === 0 || value >= 100 ? 0 : 1
  return `${value.toFixed(digits)} ${UNITS[unit]}`
}

/** Quota choices on the admin page (bytes; `null` = no quota). */
export const QUOTA_CHOICES: { label: string; bytes: number | null }[] = [
  { label: "No quota", bytes: null },
  { label: "500 MB (free plans)", bytes: 500 * 1024 * 1024 },
  { label: "1 GB", bytes: 1024 ** 3 },
  { label: "8 GB", bytes: 8 * 1024 ** 3 },
]
