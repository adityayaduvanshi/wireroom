import { defineConfig, devices } from "@playwright/test"

/**
 * End-to-end test against a running stack. By default it targets the docker compose dashboard
 * (`http://localhost:3000`); set DASHBOARD_URL to test the Vite dev server instead.
 */
export default defineConfig({
  testDir: "./e2e",
  timeout: 60_000,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? "github" : "list",
  use: {
    baseURL: process.env.DASHBOARD_URL ?? "http://localhost:3000",
    viewport: { width: 1440, height: 900 },
    trace: "retain-on-failure",
  },
  projects: [
    {
      name: "chromium",
      use: {
        ...devices["Desktop Chrome"],
        viewport: { width: 1440, height: 900 },
      },
    },
  ],
})
