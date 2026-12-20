/** Runtime endpoints. Empty `VITE_API_URL` means "same origin" (dev proxy / nginx). */
export const API_URL = (import.meta.env.VITE_API_URL ?? "").replace(/\/$/, "")

function defaultWsUrl(): string {
  const base = API_URL || window.location.origin
  const url = new URL("/v1/ws", base)
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:"
  return url.toString()
}

export const WS_URL: string = import.meta.env.VITE_WS_URL || defaultWsUrl()

/** Free, keyless vector tiles (OpenFreeMap). Any MapLibre style URL works. */
export const MAP_STYLE_URL: string =
  import.meta.env.VITE_MAP_STYLE_URL ||
  "https://tiles.openfreemap.org/styles/dark"

/** Absolute API URL for display (playground, curl). */
export function absoluteApiUrl(path: string): string {
  return new URL(path, API_URL || window.location.origin).toString()
}

/**
 * Internal admin API (retention page). It listens on the host's loopback only, so the `/admin`
 * page works in a browser on the machine running Wireroom.
 */
export const ADMIN_URL: string = (
  import.meta.env.VITE_ADMIN_URL || "http://localhost:9190"
).replace(/\/$/, "")
