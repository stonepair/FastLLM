import { describe, expect, it } from "vitest"

import { setTier, tally, tierOf, tierShares } from "./tiers"

describe("tiers", () => {
  it("reads a weight as its tier, or the nearest when custom", () => {
    expect(tierOf("4")).toEqual({ tier: "main", custom: false })
    expect(tierOf("2")).toEqual({ tier: "standard", custom: false })
    expect(tierOf("0")).toEqual({ tier: "standby", custom: false })
    expect(tierOf("3")).toEqual({ tier: "main", custom: true })
    expect(tierOf("100")).toEqual({ tier: "main", custom: true })
    expect(tierOf("x")).toEqual({ tier: "standard", custom: false })
  })

  it("counts tiers, custom apart", () => {
    expect(tally(["4", "2", "2", "3", "0"])).toEqual({
      by: { main: 1, standard: 2, light: 0, standby: 1 },
      custom: 1,
    })
  })

  it("sets a tier on the chosen members only", () => {
    const m = [
      { id: 1, weight: "2" },
      { id: 2, weight: "2" },
    ]
    expect(setTier(m, new Set([2]), "main")).toEqual([
      { id: 1, weight: "2" },
      { id: 2, weight: "4" },
    ])
  })

  it("works out each tier's share of a level", () => {
    // 5 main, 90 standard, 5 light: 20 + 180 + 5 = 205.
    const w = [
      ...Array(5).fill("4"),
      ...Array(90).fill("2"),
      ...Array(5).fill("1"),
    ]
    const s = tierShares(w)!
    expect(s.main.all).toBeCloseTo(20 / 205)
    expect(s.standard.each).toBeCloseTo(2 / 205)
    expect(s.standby.all).toBe(0)
    expect(tierShares(["0", "0"])).toBeNull()
  })
})
