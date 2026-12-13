const rtf = new Intl.RelativeTimeFormat("en", {
  numeric: "auto",
  style: "short",
})

/** "3 min. ago" style relative time. */
export function timeAgo(
  iso: string | null | undefined,
  now = Date.now()
): string {
  if (!iso) return "—"
  const seconds = Math.round((new Date(iso).getTime() - now) / 1000)
  const abs = Math.abs(seconds)
  if (abs < 60) return rtf.format(seconds, "second")
  if (abs < 3600) return rtf.format(Math.round(seconds / 60), "minute")
  if (abs < 86_400) return rtf.format(Math.round(seconds / 3600), "hour")
  return rtf.format(Math.round(seconds / 86_400), "day")
}

const nf = new Intl.NumberFormat("en")

export function formatCount(value: number | null | undefined): string {
  return value === null || value === undefined ? "—" : nf.format(value)
}

/** Flag emoji for an ISO 3166-1 alpha-2 code. */
export function flag(code: string | null | undefined): string {
  if (!code || code.length !== 2) return ""
  return String.fromCodePoint(
    ...[...code.toUpperCase()].map((c) => 0x1f1e6 + c.charCodeAt(0) - 65)
  )
}
