import { describe, expect, it } from "vitest"

import { dollars, micro, MONEY } from "./money"

describe("micro", () => {
  it("converts typed dollars without float rounding", () => {
    expect(micro("0")).toBe(0)
    expect(micro("12")).toBe(12_000_000)
    expect(micro("12.5")).toBe(12_500_000)
    expect(micro("0.000001")).toBe(1)
    // 0.1 + 0.2 in floats is 0.30000000000000004.
    expect(micro("0.3")).toBe(300_000)
    expect(micro(" 1.25 ")).toBe(1_250_000)
  })
})

describe("dollars", () => {
  it("shows micro-USD as an input value", () => {
    expect(dollars(1_250_000)).toBe("1.25")
    expect(dollars(0)).toBe("0")
    expect(dollars(null)).toBe("")
    expect(dollars(undefined)).toBe("")
  })
})

describe("MONEY", () => {
  it("accepts up to six decimals and no sign", () => {
    for (const ok of ["0", "12", "12.5", "0.000001"])
      expect(MONEY.test(ok)).toBe(true)
    for (const bad of ["-1", "1.", ".5", "1.0000001", "1e3", ""])
      expect(MONEY.test(bad)).toBe(false)
  })
})
