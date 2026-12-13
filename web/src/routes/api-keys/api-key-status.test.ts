import { describe, expect, it } from "vitest"

import { apiKey } from "@/test/fixtures"
import { matches, NO_FILTERS, statusOf } from "./api-key-status"

const now = 1_800_000_000_000

describe("statusOf", () => {
  it("is active by default", () => {
    expect(statusOf(apiKey(), now)).toBe("active")
  })

  it("checks in order: disabled, expired, no upstreams, limited", () => {
    const past = now / 1000 - 1
    expect(statusOf(apiKey({ enabled: false, expires_at: past }), now)).toBe(
      "disabled"
    )
    expect(statusOf(apiKey({ expires_at: past, groups: [] }), now)).toBe(
      "expired"
    )
    expect(
      statusOf(apiKey({ groups: [], spent: 9, spend_limit: 1 }), now)
    ).toBe("noUpstreams")
  })

  it("is limited once either cap is reached", () => {
    expect(statusOf(apiKey({ spend_limit: 5, spent: 5 }), now)).toBe("limited")
    expect(statusOf(apiKey({ period_quota: 5, period_spent: 6 }), now)).toBe(
      "limited"
    )
    expect(statusOf(apiKey({ spend_limit: 5, spent: 4 }), now)).toBe("active")
  })
})

describe("matches", () => {
  const f = (over: Partial<typeof NO_FILTERS>) => ({ ...NO_FILTERS, ...over })

  it("searches name and hint, ignoring case", () => {
    expect(matches(apiKey({ name: "Prod CI" }), f({ q: "prod" }), now)).toBe(
      true
    )
    expect(matches(apiKey(), f({ q: "WXYZ" }), now)).toBe(true)
    expect(matches(apiKey(), f({ q: "nope" }), now)).toBe(false)
  })

  it("combines filters with and, values with or", () => {
    const tk = apiKey({ groups: [2, 3], user_id: 7 })
    const both = f({ group: new Set(["3", "9"]), account: new Set(["7"]) })
    expect(matches(tk, both, now)).toBe(true)
    expect(matches(tk, { ...both, account: new Set(["8"]) }, now)).toBe(false)
  })

  it("can leave one filter out, for counting its options", () => {
    const off = f({ status: new Set(["disabled"]) })
    expect(matches(apiKey(), off, now)).toBe(false)
    expect(matches(apiKey(), off, now, "status")).toBe(true)
  })
})
