import { expiresOn } from "./api-key-fields"
import { describe, expect, it, vi } from "vitest"

import { apiKey } from "@/test/fixtures"
import {
  dayOf,
  defaults,
  endOfDay,
  expiryOf,
  schema,
  limitsOf,
} from "./api-key-form"

describe("expiry", () => {
  it("ends a chosen day at its last second", () => {
    // Tests run in UTC.
    expect(endOfDay("2026-12-31")).toBe(
      Date.UTC(2026, 11, 31, 23, 59, 59) / 1000
    )
    expect(dayOf(Date.UTC(2026, 11, 31, 12) / 1000)).toBe("2026-12-31")
  })

  it("reads each choice", () => {
    vi.useFakeTimers()
    vi.setSystemTime(Date.UTC(2026, 10, 29))
    const now = Date.UTC(2026, 10, 29) / 1000
    const v = defaults()
    expect(expiryOf({ ...v, expiry: "keep" })).toBeUndefined()
    expect(expiryOf({ ...v, expiry: "never" })).toBeNull()
    expect(expiryOf({ ...v, expiry: "30" })).toBe(now + 30 * 86_400)
    expect(expiryOf({ ...v, expiry: "custom", expiryDate: "2026-12-01" })).toBe(
      endOfDay("2026-12-01")
    )
    vi.useRealTimers()
  })
})

describe("defaults", () => {
  it("starts a new API key that never expires", () => {
    expect(defaults().expiry).toBe("never")
  })

  it("keeps an existing apiKey's expiry and limit", () => {
    const v = defaults(
      apiKey({ expires_at: 2_000_000_000, spend_limit: 5_500_000 })
    )
    expect(v.expiry).toBe("keep")
    expect(v.spendLimit).toBe("5.5")
  })
})

describe("schema", () => {
  const ok = { ...defaults(apiKey()), name: "ci" }

  it("needs at least one group", () => {
    expect(schema.safeParse(ok).success).toBe(true)
    expect(
      schema.safeParse({ ...ok, groups: [] }).error?.issues[0].path
    ).toEqual(["groups"])
  })

  it("refuses a custom expiry in the past and zero limits", () => {
    const past = { ...ok, expiry: "custom", expiryDate: "2000-01-01" }
    expect(schema.safeParse(past).success).toBe(false)
    expect(schema.safeParse({ ...ok, rpmLimit: "0" }).success).toBe(false)
  })
})

describe("limits", () => {
  const base = defaults()

  it("sends no limit by default", () => {
    expect(limitsOf(base)).toEqual({ spend_limit: null, period_quota: null })
  })

  it("is a total without a reset, a quota per period with one", () => {
    expect(limitsOf({ ...base, limit: "50", reset: "never" })).toEqual({
      spend_limit: 50_000_000,
      period_quota: null,
    })
    expect(limitsOf({ ...base, limit: "50", reset: "day" })).toEqual({
      spend_limit: null,
      period_quota: { period: "day", quota: 50_000_000 },
    })
    expect(
      limitsOf({ ...base, limit: "custom", spendLimit: "12.5", reset: "month" })
    ).toEqual({
      spend_limit: null,
      period_quota: { period: "month", quota: 12_500_000 },
    })
  })

  it("reads an existing key back as a preset or a custom amount", () => {
    const daily = defaults(
      apiKey({ period: "day", period_quota: 50_000_000, spend_limit: null })
    )
    expect([daily.limit, daily.reset]).toEqual(["50", "day"])
    const odd = defaults(apiKey({ spend_limit: 7_250_000 }))
    expect([odd.limit, odd.spendLimit, odd.reset]).toEqual([
      "custom",
      "7.25",
      "never",
    ])
  })
})

describe("expiresOn", () => {
  it("formats every choice without throwing", () => {
    for (const lang of ["zh-CN", "en-US"]) {
      expect(
        expiresOn({ expiry: "never", expiryDate: "" }, null, lang)
      ).toBeNull()
      expect(expiresOn({ expiry: "7", expiryDate: "" }, null, lang)).toMatch(
        /\d/
      )
      expect(
        expiresOn({ expiry: "custom", expiryDate: "2030-01-02" }, null, lang)
      ).toMatch(/2030/)
      expect(
        expiresOn({ expiry: "keep", expiryDate: "" }, 2_000_000_000, lang)
      ).toMatch(/2033/)
    }
  })
})
