import { describe, expect, it } from "vitest"

import { upstream, runtime } from "@/test/fixtures"
import { healthOf, isCooling, isLive } from "./health"

const now = 1_800_000_000_000

describe("healthOf", () => {
  it("names the worst thing first", () => {
    expect(healthOf(upstream({ enabled: false }), now)).toBe("disabled")
    expect(healthOf(upstream({ key: null }), now)).toBe("noKey")
    const tripped = upstream({ runtime: runtime({ tripped: true }) })
    expect(healthOf(tripped, now)).toBe("tripped")
  })

  it("tells a cooling key from a healthy one", () => {
    const cooling = upstream({
      runtime: runtime({ cooling_until: now + 60_000 }),
    })
    expect(healthOf(cooling, now)).toBe("cooling")
    // A cooldown that has passed no longer counts.
    const over = upstream({ runtime: runtime({ cooling_until: now - 1 }) })
    expect(healthOf(over, now)).toBe("healthy")
    expect(isCooling(over, now)).toBe(false)
  })
})

describe("isLive", () => {
  it("treats an upstream without a key as not live", () => {
    expect(isLive(upstream({ key: null }))).toBe(false)
    expect(isLive(upstream())).toBe(true)
  })
})
