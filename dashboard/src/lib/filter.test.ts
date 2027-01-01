import { describe, expect, it } from "vitest"

import {
  cleanFilter,
  feedFilter,
  filterFromParams,
  filterToParams,
  liveFilter,
  toggleValue,
} from "@/lib/filter"
import { toSearch } from "@/hooks/use-url-filter"

describe("filter URL state", () => {
  it("round-trips every kind of field through the query string", () => {
    const filter = {
      country: ["IN", "GB"],
      category: ["politics"],
      lang: ["en"],
      q: "climate summit",
      from: "24h",
      importance_min: 0.5,
      has_image: true,
      bbox: [-10, 35, 30, 60],
      near: { lat: 51.5, lon: -0.1, radius_km: 25 },
    }
    const params = filterToParams(filter)
    expect(params.get("country")).toBe("IN,GB")
    expect(params.get("q")).toBe("climate summit")
    expect(filterFromParams(new URLSearchParams(params.toString()))).toEqual(
      filter
    )
  })

  it("accepts repeated and comma-separated list parameters and ignores junk", () => {
    const f = filterFromParams(
      new URLSearchParams(
        "country=IN&country=GB,US&importance_min=abc&bbox=1,2,3&colour=red"
      )
    )
    expect(f).toEqual({ country: ["IN", "GB", "US"] })
  })

  it("drops empty values so URLs stay canonical", () => {
    expect(
      cleanFilter({ country: [], q: "", from: null, lang: ["en"] })
    ).toEqual({ lang: ["en"] })
    expect(toSearch({ country: [] }, { follow_map: false, layers: null })).toBe(
      ""
    )
    expect(
      toSearch({ continent: ["europe"] }, { follow_map: true, layers: null })
    ).toBe("?continent=europe&follow_map=1")
    expect(
      toSearch({}, { follow_map: false, layers: ["earthquakes", "flights"] })
    ).toBe("?layers=earthquakes%2Cflights")
    expect(toSearch({}, { follow_map: false, layers: [] })).toBe("?layers=")
  })

  it("keeps aircraft out of the feed unless events are asked for", () => {
    expect(feedFilter({ country: ["IN"] })).toEqual({
      country: ["IN"],
      exclude_event_kind: ["flight"],
    })
    expect(feedFilter({ event_kind: ["flight"] })).toEqual({
      event_kind: ["flight"],
    })
    expect(feedFilter({ layer: ["flights"] })).toEqual({ layer: ["flights"] })
  })

  it("toggles list values", () => {
    const once = toggleValue({}, "country", "IN")
    expect(once).toEqual({ country: ["IN"] })
    expect(toggleValue(once, "country", "IN")).toEqual({})
  })

  it("live subscriptions keep the search text and drop time bounds", () => {
    expect(
      liveFilter({ q: "x", from: "24h", to: "1h", country: ["IN"] })
    ).toEqual({ q: "x", country: ["IN"] })
  })
})
