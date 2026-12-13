import { describe, expect, it } from "vitest"

import { upstream, group } from "@/test/fixtures"
import {
  changedOrders,
  modelsOf,
  placeChange,
  startOrder,
  typedOrders,
  unordered,
} from "./model-order"

const a = upstream({ id: 1, models: [{ model: "gpt" }, { model: "o3" }] })
const b = upstream({ id: 2, models: [{ model: "gpt" }] })
const c = upstream({ id: 3, models: [{ model: "o3" }, { model: "gpt" }] })
const all = [a, b, c]
const typed = (id: number, priority: number, weight = 2) => ({
  id,
  priority: String(priority),
  weight: String(weight),
})
const members = [typed(1, 9), typed(2, 1), typed(3, 1)]

describe("modelsOf", () => {
  it("lists the most served model first among undated ones", () => {
    expect(modelsOf([1, 2, 3], all)).toEqual(["gpt", "o3"])
    expect(modelsOf([2], all)).toEqual(["gpt"])
  })

  it("puts the newest releases first", () => {
    const dated = [
      upstream({
        id: 1,
        models: [{ model: "old" }, { model: "new" }],
        released: { old: "2024-01-01", new: "2025-06-01" },
      }),
      upstream({ id: 2, models: [{ model: "old" }, { model: "undated" }] }),
    ]
    expect(modelsOf([1, 2], dated)).toEqual(["new", "old", "undated"])
  })
})

describe("a model's own order", () => {
  it("starts from the group's, for the upstreams serving it", () => {
    expect(startOrder(members, all, "o3")).toEqual([typed(1, 9), typed(3, 1)])
  })

  it("leaves upstreams without a place for the end", () => {
    const own = [typed(3, 5)]
    expect(unordered(own, members, all, "o3")).toEqual([typed(1, 9)])
    expect(unordered(own, members, all, "gpt").map((m) => m.id)).toEqual([1, 2])
  })

  it("reads a group's orders", () => {
    const g = group({
      model_orders: [
        { model: "o3", upstreams: [{ id: 3, priority: 5, weight: 2 }] },
      ],
    })
    expect(typedOrders(g)).toEqual({ o3: [typed(3, 5, 2)] })
  })
})

describe("changedOrders", () => {
  it("sends only what changed", () => {
    const before = { o3: [typed(3, 5)] }
    expect(changedOrders(before, before, members, all)).toEqual([])
    expect(changedOrders(before, { o3: [typed(3, 6)] }, members, all)).toEqual([
      { model: "o3", upstreams: [{ id: 3, priority: 6, weight: 2 }] },
    ])
    expect(changedOrders(before, { o3: null }, members, all)).toEqual([
      { model: "o3", upstreams: null },
    ])
    expect(changedOrders({}, { gpt: [typed(2, 3)] }, members, all)).toEqual([
      { model: "gpt", upstreams: [{ id: 2, priority: 3, weight: 2 }] },
    ])
  })

  it("drops upstreams that left, and an order left with none", () => {
    const left = [typed(1, 9)]
    expect(
      changedOrders({}, { o3: [typed(3, 5), typed(1, 2)] }, left, all)
    ).toEqual([{ model: "o3", upstreams: [{ id: 1, priority: 2, weight: 2 }] }])
    // Leaving the group already drops an upstream's places on the server.
    expect(
      changedOrders({ o3: [typed(3, 5)] }, { o3: [typed(3, 6)] }, left, all)
    ).toEqual([])
    expect(changedOrders({}, { o3: [typed(3, 5)] }, left, all)).toEqual([])
  })
})

describe("placeChange", () => {
  const g = group({
    id: 7,
    upstreams: [
      { id: 1, priority: 9, weight: 2 },
      { id: 2, priority: 1, weight: 2 },
      { id: 3, priority: 1, weight: 2 },
    ],
    model_orders: [
      { model: "o3", upstreams: [{ id: 1, priority: 5, weight: 4 }] },
    ],
  })

  it("moves the upstream in the group's order for a model following it", () => {
    expect(placeChange(g, all, "gpt", 2, { priority: 9, weight: 1 })).toEqual({
      add_upstreams: [{ id: 2, priority: 9, weight: 1 }],
    })
    expect(placeChange(g, all, null, 2, { priority: 9, weight: 1 })).toEqual({
      add_upstreams: [{ id: 2, priority: 9, weight: 1 }],
    })
  })

  it("changes a model's own order, keeping the other places", () => {
    expect(placeChange(g, all, "o3", 3, { priority: 5, weight: 1 })).toEqual({
      model_orders: [
        {
          model: "o3",
          upstreams: [
            { id: 1, priority: 5, weight: 4 },
            { id: 3, priority: 5, weight: 1 },
          ],
        },
      ],
    })
  })
})
