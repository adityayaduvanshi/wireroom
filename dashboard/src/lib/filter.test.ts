import { describe, expect, it } from "vitest"

import {
  cleanFilter,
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
    expect(toSearch({ country: [] }, { follow_map: false })).toBe("")
    expect(toSearch({ continent: ["europe"] }, { follow_map: true })).toBe(
      "?continent=europe&follow_map=1"
    )
  })

  it("toggles list values", () => {
    const once = toggleValue({}, "country", "IN")
    expect(once).toEqual({ country: ["IN"] })
    expect(toggleValue(once, "country", "IN")).toEqual({})
  })

  it("live subscriptions drop full-text and time bounds", () => {
    expect(
      liveFilter({ q: "x", from: "24h", to: "1h", country: ["IN"] })
    ).toEqual({ country: ["IN"] })
  })
})
