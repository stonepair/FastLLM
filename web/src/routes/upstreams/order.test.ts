import { describe, expect, it } from "vitest"

import type { Membership } from "@/api/types"
import { upstream, group } from "@/test/fixtures"
import {
  bestRank,
  failoverOrder,
  levelRanks,
  membersOf,
  modelOrder,
  ranksByGroup,
  ranksForModel,
  unorderedIn,
  shareIn,
  shares,
} from "./order"

const at = (id: number, priority: number, weight = 2): Membership => ({
  id,
  priority,
  weight,
})

describe("order within a group", () => {
  // `a` leads group 1 and backs up group 2; `b` the other way round.
  const a = upstream({ id: 1, name: "a", groups: [at(1, 9), at(2, 1)] })
  const b = upstream({ id: 2, name: "b", groups: [at(1, 1, 3), at(2, 9)] })
  const off = upstream({
    id: 3,
    name: "off",
    enabled: false,
    groups: [at(1, 99)],
  })
  const all = [a, b, off]

  it("ranks each group's live levels first, highest first", () => {
    const ranks = levelRanks(membersOf(all, 1))
    expect(ranks.get(9)).toBe(0)
    expect(ranks.get(1)).toBe(1)
    // A disabled upstream at 99 does not push the real first level down.
    expect(ranks.get(99)).toBe(2)
  })

  it("gives one upstream a different rank in each group", () => {
    const ranks = ranksByGroup(all)
    expect(ranks.get(1)!.get(1)).toBe(0)
    expect(ranks.get(2)!.get(1)).toBe(1)
    expect(ranks.get(2)!.get(2)).toBe(0)
    // Its best rank anywhere, for the level filter.
    expect(bestRank(a, ranks)).toBe(0)
    expect(bestRank(upstream({ groups: [] }), ranks)).toBeNull()
  })

  it("splits a level by weight and walks levels in order", () => {
    const c = upstream({ id: 4, name: "c", groups: [at(1, 1, 1)] })
    expect(shareIn([a, b, c], b, 1)).toBe(0.75)
    expect(shareIn([a, b, c], a, 1)).toBe(1)
    expect(shareIn(all, off, 1)).toBeNull()
    expect(
      failoverOrder(
        membersOf([a, b, c], 1).map((m) => ({ ...m, place: m.place }))
      ).map((m) => m.upstream.name)
    ).toEqual(["a", "b", "c"])
  })
})

describe("a model's order in a group", () => {
  const a = upstream({
    id: 1,
    name: "a",
    models: [{ model: "gpt" }, { model: "o3" }],
    groups: [at(7, 9)],
  })
  const b = upstream({
    id: 2,
    name: "b",
    models: [{ model: "o3" }],
    groups: [at(7, 1)],
  })
  const c = upstream({
    id: 3,
    name: "c",
    models: [{ model: "o3" }],
    groups: [at(7, 9)],
  })
  const all = [a, b, c]

  it("follows the group's for a model without its own", () => {
    const g = group({ id: 7 })
    const o = modelOrder(all, g, "gpt")
    expect(o.own).toBe(false)
    expect(o.members.map((m) => m.upstream.name)).toEqual(["a"])
  })

  it("uses the model's own, unplaced upstreams last", () => {
    const g = group({
      id: 7,
      model_orders: [
        {
          model: "o3",
          upstreams: [at(2, 9), { id: 1, priority: 1, weight: 3 }],
        },
      ],
    })
    const o = modelOrder(all, g, "o3")
    expect(o.own).toBe(true)
    const order = failoverOrder(o.members)
    expect(order.map((m) => [m.upstream.name, m.unordered])).toEqual([
      ["b", false],
      ["a", false],
      ["c", true],
    ])
    expect(levelRanks(o.members).size).toBe(3)
    expect(shares(o.members).get(1)).toBe(1)
  })

  it("ranks for one model among only the upstreams serving it", () => {
    // Group default: a and c at 9, b at 1. For gpt only a serves it: a
    // is the first level there alone, not one of two.
    const g = group({ id: 7 })
    expect([...ranksForModel(all, g, "gpt")]).toEqual([[1, 0]])
    // For o3 (following the default): a and c primary, b fallback 1.
    expect(ranksForModel(all, g, "o3")).toEqual(
      new Map([
        [1, 0],
        [2, 1],
        [3, 0],
      ])
    )
    // With the model's own order, that order.
    const own = group({
      id: 7,
      model_orders: [{ model: "o3", upstreams: [at(2, 9), at(1, 1)] }],
    })
    expect(ranksForModel(all, own, "o3")).toEqual(
      new Map([
        [2, 0],
        [1, 1],
        [3, 2],
      ])
    )
  })

  it("reports the models with upstreams left out", () => {
    const g = group({
      id: 7,
      model_orders: [{ model: "o3", upstreams: [at(2, 9), at(1, 1)] }],
    })
    expect(
      unorderedIn(all, g).map((x) => [x.model, x.upstreams.map((c) => c.name)])
    ).toEqual([["o3", ["c"]]])
    expect(unorderedIn(all, group({ id: 7 }))).toEqual([])
  })
})
