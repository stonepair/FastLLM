import { describe, expect, it } from "vitest"

import { problem, same } from "./settings-form"

describe("problem", () => {
  const days = { type: "int", min: 0, max: 36500 } as const

  it("checks whole numbers against the range", () => {
    expect(problem(days, 30)).toBeNull()
    expect(problem(days, 0)).toBeNull()
    expect(problem(days, -1)).toBe("settings.invalid.range")
    expect(problem(days, 40000)).toBe("settings.invalid.range")
    expect(problem(days, 1.5)).toBe("settings.invalid.int")
    // What the input holds while someone types letters.
    expect(problem(days, "3x")).toBe("settings.invalid.int")
  })

  it("accepts UTC offsets as the server does", () => {
    const tz = { type: "utc_offset" } as const
    for (const ok of ["+08:00", "-05:30", "+0800", "UTC", "z", " +14:00 "])
      expect(problem(tz, ok)).toBeNull()
    for (const bad of ["+15:00", "8", "+08:60", "Asia/Shanghai", ""])
      expect(problem(tz, bad)).toBe("settings.invalid.offset")
  })

  it("has nothing to say about switches and choices", () => {
    expect(problem({ type: "bool" }, true)).toBeNull()
    expect(problem({ type: "enum", values: ["a"] }, "a")).toBeNull()
  })
})

describe("same", () => {
  it("compares id lists as sets", () => {
    expect(same([3, 1], [1, 3])).toBe(true)
    expect(same([1], [1, 3])).toBe(false)
  })

  it("compares other values exactly", () => {
    expect(same(30, 30)).toBe(true)
    expect(same("+08:00", "+08:00")).toBe(true)
    expect(same(false, true)).toBe(false)
  })
})
