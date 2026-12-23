import { describe, expect, it } from "vitest"

import type { ModelPrice } from "@/api/types"
import { groupPrices, scaled } from "./price-scale"

const price = (model: string, over: Partial<ModelPrice> = {}): ModelPrice => ({
  model,
  input: 1_000_000,
  output: 3_000_000,
  ...over,
})

describe("scaled", () => {
  it("leaves a 1x price as it is", () => {
    const p = price("m")
    expect(scaled(p, 1_000_000)).toBe(p)
  })

  it("uses the group ratio for original CNY rates and their bands", () => {
    const p = price("glm-5-turbo", {
      cny_rates: price("glm-5-turbo", {
        input: 5_000_000,
        output: 22_000_000,
        tiers: [{ above_tokens: 32_000, input: 7_000_000, output: 26_000_000 }],
      }),
    })
    expect(scaled(p, 2_000_000).cny_rates).toMatchObject({
      input: 10_000_000,
      output: 44_000_000,
      tiers: [{ above_tokens: 32_000, input: 14_000_000, output: 52_000_000 }],
    })
  })

  it("scales every amount, keeping what falls back to another price", () => {
    const p = price("m", {
      cache_read: 100_000,
      cache_write: null,
      per_request: 10,
      web_search: 25_000,
      tiers: [{ above_tokens: 200_000, input: 2_000_000, output: 6_000_000 }],
    })
    const s = scaled(p, 1_500_000)
    expect([s.input, s.output, s.cache_read, s.cache_write]).toEqual([
      1_500_000,
      4_500_000,
      150_000,
      null,
    ])
    expect([s.per_request, s.web_search]).toEqual([15, 37_500])
    expect(s.tiers?.[0]).toMatchObject({ input: 3_000_000, output: 9_000_000 })
  })
})

describe("groupPrices", () => {
  it("prices the group's models and lists those without one", () => {
    const { priced, unpriced } = groupPrices(
      ["b", "a", "z", "y"],
      [price("a"), price("b"), price("other")],
      2_000_000
    )
    expect(priced.map((p) => [p.model, p.input])).toEqual([
      ["b", 2_000_000],
      ["a", 2_000_000],
    ])
    expect(unpriced).toEqual(["y", "z"])
  })
})
