import { describe, expect, it } from "vitest"

import {
  matchesPriceFields,
  parsePriceFilters,
  type PriceFilterFields,
} from "./filters"

const official: PriceFilterFields = {
  seller: "maker",
  vendor: "example",
  capabilities: ["vision"],
  search: ["Example 1"],
}
const supplier: PriceFilterFields = {
  ...official,
  seller: "provider",
}

describe("price table seller filters", () => {
  it("shows only official pricing by default and keeps selections in their own group", () => {
    expect(matchesPriceFields(official, {})).toBe(true)
    expect(matchesPriceFields(supplier, {})).toBe(false)
    expect(matchesPriceFields(official, { maker: ["example"] })).toBe(true)
    expect(matchesPriceFields(supplier, { maker: ["example"] })).toBe(false)
    expect(matchesPriceFields(official, { provider: ["example"] })).toBe(false)
    expect(matchesPriceFields(supplier, { provider: ["example"] })).toBe(true)
  })

  it("combines seller groups while still applying capability and search", () => {
    const filters = parsePriceFilters({
      maker: "example",
      provider: "example",
      capability: "vision",
      q: "Example",
    })
    expect(matchesPriceFields(official, filters)).toBe(true)
    expect(matchesPriceFields(supplier, filters)).toBe(true)
    expect(matchesPriceFields({ ...supplier, capabilities: [] }, filters)).toBe(
      false
    )
    expect(matchesPriceFields(supplier, { ...filters, q: "another" })).toBe(
      false
    )
  })

  it("keeps older vendor links and counts options across both seller groups", () => {
    const filters = parsePriceFilters({ vendor: "example" })
    expect(matchesPriceFields(official, filters)).toBe(true)
    expect(matchesPriceFields(supplier, filters)).toBe(true)
    expect(
      matchesPriceFields(supplier, { maker: ["example"] }, "provider")
    ).toBe(true)
  })
})
