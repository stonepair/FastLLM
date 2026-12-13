import { describe, expect, it } from "vitest"

import { upstream } from "@/test/fixtures"
import { matches, orderScope, parseFilters } from "./filters"

const now = 1_800_000_000_000

describe("parseFilters", () => {
  it("reads lists and drops values it cannot use", () => {
    expect(
      parseFilters({
        model: "gpt-4o",
        status: ["healthy", "bogus"],
        tag: ["region:us", "nocolon"],
        q: "",
      })
    ).toEqual({
      q: undefined,
      model: ["gpt-4o"],
      vendor: undefined,
      protocol: undefined,
      status: ["healthy"],
      group: undefined,
      tag: ["region:us"],
    })
  })
})

describe("matches", () => {
  const ctx = { now }

  it("matches an upstream in no group with `none`", () => {
    expect(matches(upstream(), { group: ["none"] }, ctx)).toBe(true)
    const inThree = upstream({ groups: [{ id: 3, priority: 0, weight: 2 }] })
    expect(matches(inThree, { group: ["none"] }, ctx)).toBe(false)
  })

  it("needs one value of each tag key", () => {
    const c = upstream({
      tags: [
        { key: "Region", value: "us" },
        { key: "billing", value: "card" },
      ],
    })
    expect(
      matches(c, { tag: ["region:us", "region:eu", "billing:card"] }, ctx)
    ).toBe(true)
    expect(matches(c, { tag: ["region:eu", "billing:card"] }, ctx)).toBe(false)
  })
})

describe("orderScope", () => {
  it("needs one group and one model, or one model and the only group", () => {
    expect(orderScope({ group: ["1"], model: ["m"] })).toEqual({
      group: 1,
      model: "m",
    })
    expect(orderScope({ model: ["m"] })).toBeNull()
    expect(orderScope({ model: ["m"] }, 3)).toEqual({ group: 3, model: "m" })
    expect(orderScope({ group: ["1", "2"], model: ["m"] }, 3)).toBeNull()
    expect(orderScope({ group: ["none"], model: ["m"] }, 3)).toBeNull()
    expect(orderScope({ model: ["m", "n"] }, 3)).toBeNull()
  })
})
