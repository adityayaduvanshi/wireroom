import { describe, expect, it } from "vitest"

import { formatBytes, formatKeep, keepSteps, stepIndex } from "@/lib/retention"

const DAY = 86_400

describe("keepSteps", () => {
  it("keeps the steps within the bounds and ends with forever when allowed", () => {
    const steps = keepSteps(
      { min_secs: 3 * DAY, max_secs: 30 * DAY, forever_allowed: true },
      7 * DAY
    )
    expect(steps).toEqual([3 * DAY, 7 * DAY, 14 * DAY, 30 * DAY, null])
  })

  it("adds a current value that is not a standard step", () => {
    const steps = keepSteps(
      { min_secs: 600, max_secs: 7 * DAY, forever_allowed: false },
      5 * DAY
    )
    expect(steps).toContain(5 * DAY)
    expect(steps).not.toContain(null)
    expect(steps).toEqual([...steps].sort((a, b) => (a ?? 0) - (b ?? 0)))
  })
})

describe("stepIndex", () => {
  it("finds exact values, forever and the nearest step", () => {
    const steps = [3600, DAY, 2 * DAY, null]
    expect(stepIndex(steps, DAY)).toBe(1)
    expect(stepIndex(steps, null)).toBe(3)
    expect(stepIndex(steps, 2 * DAY - 10)).toBe(2)
  })
})

describe("formatting", () => {
  it("formats retention times", () => {
    expect(formatKeep(null)).toBe("forever")
    expect(formatKeep(1800)).toBe("30m")
    expect(formatKeep(2 * DAY)).toBe("2d")
    expect(formatKeep(DAY + 12 * 3600)).toBe("1d 12h")
    expect(formatKeep(365 * DAY)).toBe("1y")
  })

  it("formats byte sizes", () => {
    expect(formatBytes(512)).toBe("512 B")
    expect(formatBytes(1536)).toBe("1.5 KB")
    expect(formatBytes(230 * 1024 * 1024)).toBe("230 MB")
    expect(formatBytes(null)).toBe("—")
  })
})
