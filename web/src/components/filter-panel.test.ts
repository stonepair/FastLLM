import { describe, expect, it } from "vitest"

import { type FilterSection, available } from "./filter-panel"

const section = (
  counts: Record<string, number>,
  selected: string[] = []
): FilterSection => ({
  key: "k",
  title: "K",
  options: Object.entries(counts).map(([value, count]) => ({
    value,
    label: value,
    count,
  })),
  selected: new Set(selected),
  onChange: () => {},
})

const values = (s: FilterSection) => s.options.map((o) => o.value)

describe("available", () => {
  it("drops values that would leave nothing", () => {
    expect(values(available(section({ a: 2, b: 0, c: 1 })))).toEqual(["a", "c"])
  })

  it("keeps chosen values even at zero, so they can be undone", () => {
    expect(values(available(section({ a: 0, b: 0 }, ["b"])))).toEqual(["b"])
  })

  it("leaves a dimension with nothing left empty, so it is not drawn", () => {
    expect(available(section({ a: 0, b: 0 })).options).toEqual([])
  })
})
