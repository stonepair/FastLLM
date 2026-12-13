import { describe, expect, it } from "vitest"

import {
  fromLevels,
  levelShares,
  moveLevel,
  placeLast,
  splitBelow,
  toLevels,
} from "./levels"

const m = (id: number, priority: number | string, weight = 2) => ({
  id,
  priority: String(priority),
  weight: String(weight),
})
const ids = (levels: ReturnType<typeof toLevels>) =>
  levels.map((l) => l.map((x) => x.id))

describe("levels", () => {
  const members = [m(1, 10), m(2, 5), m(3, 10), m(4, -2)]

  it("groups by priority, highest first", () => {
    expect(ids(toLevels(members))).toEqual([[1, 3], [2], [4]])
  })

  it("saves an untouched order unchanged", () => {
    expect(fromLevels(toLevels(members))).toEqual([
      m(1, 10),
      m(3, 10),
      m(2, 5),
      m(4, -2),
    ])
  })

  it("moves a member between levels, or to a new one at an end", () => {
    const l = toLevels(members)
    expect(ids(moveLevel(l, 2, -1))).toEqual([[1, 3, 2], [4]])
    expect(ids(moveLevel(l, 1, -1))).toEqual([[1], [3], [2], [4]])
    expect(ids(moveLevel(l, 4, 1))).toEqual([[1, 3], [2], [4]])
    expect(ids(moveLevel(l, 2, 1))).toEqual([
      [1, 3],
      [4, 2],
    ])
  })

  it("splits a member into a level of its own below", () => {
    expect(ids(splitBelow(toLevels(members), 1))).toEqual([[3], [1], [2], [4]])
    // A level alone cannot split.
    expect(ids(splitBelow(toLevels(members), 2))).toEqual([[1, 3], [2], [4]])
  })

  it("keeps priorities in order after moves", () => {
    const saved = fromLevels(moveLevel(toLevels(members), 4, -1))
    const at = new Map(saved.map((x) => [x.id, Number(x.priority)]))
    expect(at.get(1)).toBe(at.get(3))
    expect(at.get(2)).toBe(at.get(4))
    expect(at.get(1)!).toBeGreaterThan(at.get(2)!)
    // Levels made up from equal numbers get distinct ones.
    const split = fromLevels(splitBelow(toLevels(members), 1))
    const p = new Map(split.map((x) => [x.id, Number(x.priority)]))
    expect(p.get(3)!).toBeGreaterThan(p.get(1)!)
    expect(p.get(1)!).toBeGreaterThan(p.get(2)!)
  })

  it("places an upstream last, in a level of its own", () => {
    const placed = placeLast([m(1, 10), m(3, 10)], m(9, 10, 3))
    expect(ids(toLevels(placed))).toEqual([[1, 3], [9]])
  })

  it("shares a level by weight", () => {
    const s = levelShares([m(1, 0, 3), m(2, 0, 1)])
    expect(s.get(1)).toBe(0.75)
    expect(levelShares([m(1, 0, 0)]).get(1)).toBeNull()
  })
})
