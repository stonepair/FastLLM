import { describe, expect, it } from "vitest"

import {
  bounds,
  parseRange,
  parseStamp,
  rangeFromParam,
  rangeToParam,
  sameRange,
  shortCode,
  type TimeRange,
} from "./time-range"

// Saturday 2026-11-28 21:28 UTC (tests run in UTC).
const now = Date.UTC(2026, 10, 28, 21, 28)
const at = (y: number, mo: number, d: number, h = 0, mi = 0) =>
  Date.UTC(y, mo - 1, d, h, mi)

describe("bounds", () => {
  it("runs relative ranges up to now", () => {
    expect(bounds({ kind: "relative", key: "1h" }, now)).toEqual({
      since: now - 3_600_000,
    })
  })

  it("starts weeks on Monday", () => {
    expect(bounds({ kind: "period", key: "thisWeek" }, now).since).toBe(
      at(2026, 11, 23)
    )
    expect(bounds({ kind: "period", key: "prevWeek" }, now)).toEqual({
      since: at(2026, 11, 16),
      until: at(2026, 11, 23),
    })
  })

  it("ends yesterday at midnight today", () => {
    expect(bounds({ kind: "period", key: "yesterday" }, now)).toEqual({
      since: at(2026, 11, 27),
      until: at(2026, 11, 28),
    })
  })
})

it("labels a range by its length", () => {
  expect(shortCode({ kind: "period", key: "today" }, now)).toBe("21h")
  expect(shortCode({ kind: "period", key: "thisWeek" }, now)).toBe("6d")
  expect(shortCode({ kind: "relative", key: "1w" }, now)).toBe("1w")
})

describe("parseStamp", () => {
  it("reads local times and bare dates", () => {
    expect(parseStamp("2026-11-27 21:28")).toBe(at(2026, 11, 27, 21, 28))
    expect(parseStamp("2026-11-27T21:28:05")).toBe(
      at(2026, 11, 27, 21, 28) + 5_000
    )
    expect(parseStamp("2026-11-27")).toBe(at(2026, 11, 27))
  })

  it("rejects what Date would roll over", () => {
    expect(parseStamp("2026-02-30")).toBeNull()
    expect(parseStamp("2026-11-27 25:00")).toBeNull()
    expect(parseStamp("yesterday")).toBeNull()
  })
})

describe("parseRange", () => {
  it("runs a bare end date to the end of that day", () => {
    expect(parseRange("2026-11-01 – 2026-11-02")).toEqual({
      from: at(2026, 11, 1),
      to: at(2026, 11, 3),
    })
  })

  it("accepts other separators and refuses backwards ranges", () => {
    expect(parseRange("2026-11-01 09:00 至 2026-11-01 18:00")).toEqual({
      from: at(2026, 11, 1, 9),
      to: at(2026, 11, 1, 18),
    })
    expect(parseRange("2026-11-02 – 2026-11-01")).toBeNull()
  })
})

describe("URL parameter", () => {
  const cases: TimeRange[] = [
    { kind: "relative", key: "1d" },
    { kind: "period", key: "prevMonth" },
    { kind: "live" },
    { kind: "custom", from: at(2026, 11, 1, 9), to: at(2026, 11, 28, 18, 30) },
  ]
  it.each(cases)("round-trips %o", (r) => {
    const back = rangeFromParam(rangeToParam(r))
    expect(back && sameRange(back, r)).toBe(true)
  })

  it("ignores anything else", () => {
    expect(rangeFromParam("forever")).toBeUndefined()
    expect(rangeFromParam(7)).toBeUndefined()
  })
})
