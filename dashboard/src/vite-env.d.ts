/// <reference types="vite/client" />

interface ImportMetaEnv {
  /** Gateway base URL; empty = same origin (dev proxy / nginx). */
  readonly VITE_API_URL?: string
  /** WebSocket URL; defaults to `<API_URL>/v1/ws`. */
  readonly VITE_WS_URL?: string
  /** MapLibre style URL; defaults to OpenFreeMap dark. */
  readonly VITE_MAP_STYLE_URL?: string
  /** MapLibre style URL for the light theme; defaults to OpenFreeMap positron. */
  readonly VITE_MAP_STYLE_URL_LIGHT?: string
  /** Admin API base URL (default http://localhost:9190). */
  readonly VITE_ADMIN_URL?: string
}

interface ImportMeta {
  readonly env: ImportMetaEnv
}
