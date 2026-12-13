import { describe, expect, it } from "vitest"

import { FEED_CAP, type FeedEntry, mergeNewest } from "@/hooks/use-live-feed"
import { groupByCluster } from "@/components/live-feed"

const entry = (id: string, cluster?: string): FeedEntry => ({
  item: { id, cluster_id: cluster } as FeedEntry["item"],
  live: true,
  receivedAt: 0,
})

describe("feed merging", () => {
  it("puts new items first, drops duplicates and caps the list", () => {
    const merged = mergeNewest(
      [entry("c"), entry("b")],
      [entry("b"), entry("a")]
    )
    expect(merged.map((e) => e.item.id)).toEqual(["c", "b", "a"])
    const many = Array.from({ length: FEED_CAP + 50 }, (_, i) =>
      entry(String(i))
    )
    expect(mergeNewest(many, [])).toHaveLength(FEED_CAP)
  })

  it("groups a story cluster under its newest item", () => {
    const groups = groupByCluster([
      entry("3", "k"),
      entry("2"),
      entry("1", "k"),
    ])
    expect(groups.map((g) => [g.lead.item.id, g.others])).toEqual([
      ["3", 1],
      ["2", 0],
    ])
  })
})
