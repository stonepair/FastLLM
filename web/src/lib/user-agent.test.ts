import { describe, expect, it } from "vitest"

import { describeBrowser } from "./user-agent"

describe("describeBrowser", () => {
  it("names the browser and system", () => {
    expect(
      describeBrowser(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
      )
    ).toEqual({ name: "Chrome · macOS", mobile: false })
    expect(
      describeBrowser(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0"
      ).name
    ).toBe("Edge · Windows")
    expect(
      describeBrowser(
        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1"
      )
    ).toEqual({ name: "Safari · iOS", mobile: true })
  })

  it("leaves what it does not know unnamed", () => {
    expect(describeBrowser(null)).toEqual({ name: null, mobile: false })
    expect(describeBrowser("something/1.0").name).toBeNull()
  })
})
