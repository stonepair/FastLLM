import { expect, it } from "vitest"
import { previousWindow, usageWindow } from "./usage-period"
it("anchors rolling dates to the gateway day across year boundaries", () => {
  expect(usageWindow("2026-01-01", "yesterday")).toEqual({
    from: "2025-12-31",
    to: "2025-12-31",
  })
  expect(usageWindow("2026-01-01", 7)).toEqual({
    from: "2025-12-26",
    to: "2026-01-01",
  })
})
it("includes leap days and stops the current month at today", () => {
  expect(usageWindow("2024-03-04", "prevMonth")).toEqual({
    from: "2024-02-01",
    to: "2024-02-29",
  })
  expect(usageWindow("2024-03-04", "thisMonth")).toEqual({
    from: "2024-03-01",
    to: "2024-03-04",
  })
})
it("compares adjacent inclusive windows across leap days and years", () => {
  expect(previousWindow("2024-03-01", "2024-03-03")).toEqual({
    from: "2024-02-27",
    to: "2024-02-29",
  })
  expect(previousWindow("2026-01-01", "2026-01-01")).toEqual({
    from: "2025-12-31",
    to: "2025-12-31",
  })
})
