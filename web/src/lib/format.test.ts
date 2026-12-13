import { describe, expect, it } from "vitest"

import { dateTime, duration, percent, ratio, usd } from "./format"

describe("usd", () => {
  it("keeps enough digits that a non-zero amount never reads as $0.00", () => {
    expect(usd(0, "en-US")).toBe("$0.00")
    expect(usd(6, "en-US")).toBe("$0.000006")
    expect(usd(4_200, "en-US")).toBe("$0.0042")
    expect(usd(1_230_000, "en-US")).toBe("$1.23")
    expect(usd(1_234_000_000, "en-US")).toBe("$1,234")
    expect(usd(-500_000, "en-US")).toBe("-$0.50")
  })
})

describe("percent", () => {
  it("shows one decimal below 10%", () => {
    expect(percent(0, 0)).toBe("0%")
    expect(percent(1, 250)).toBe("0.4%")
    expect(percent(12, 100)).toBe("12%")
  })
})

it("formats ratios, durations and times", () => {
  expect(ratio(1_000_000)).toBe("1×")
  expect(ratio(1_200_000)).toBe("1.2×")
  expect(ratio(333_333)).toBe("0.333×")
  expect(duration(812)).toBe("812 ms")
  expect(duration(1_400)).toBe("1.4 s")
  expect(dateTime(Date.UTC(2026, 10, 27, 15, 54, 2))).toBe(
    "2026-11-27 15:54:02"
  )
})
