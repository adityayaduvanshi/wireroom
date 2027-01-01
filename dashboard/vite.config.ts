import { resolve } from "node:path"
import tailwindcss from "@tailwindcss/vite"
import react from "@vitejs/plugin-react"
import { defineConfig, loadEnv } from "vite"

/** Public address of the site, for the canonical link and social previews (`VITE_SITE_URL`). */
const DEFAULT_SITE_URL = "https://wire.encra.dev"

// https://vite.dev/config/
export default defineConfig(({ mode }) => {
  // The repository's .env (WIREROOM_GATEWAY_PORT) decides where the dev proxy points.
  const root = loadEnv(mode, resolve(import.meta.dirname, ".."), "WIREROOM_")
  const gateway =
    process.env.WIREROOM_GATEWAY_URL ??
    `http://localhost:${root.WIREROOM_GATEWAY_PORT ?? "8080"}`
  const siteUrl = (
    loadEnv(mode, import.meta.dirname, "VITE_").VITE_SITE_URL ||
    DEFAULT_SITE_URL
  ).replace(/\/+$/, "")
  return {
    plugins: [
      react(),
      tailwindcss(),
      {
        name: "site-url",
        transformIndexHtml: (html) => html.replaceAll("%SITE_URL%", siteUrl),
      },
    ],
    resolve: {
      alias: {
        "@": resolve(import.meta.dirname, "./src"),
      },
    },
    server: {
      port: 5173,
      proxy: {
        "/v1": { target: gateway, ws: true, changeOrigin: true },
        "/openapi.json": { target: gateway, changeOrigin: true },
      },
    },
    worker: { format: "es" as const },
    build: {
      chunkSizeWarningLimit: 1500,
    },
  }
})
