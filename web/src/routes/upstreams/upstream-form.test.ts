import { describe, expect, it } from "vitest"

import { upstream, group, key } from "@/test/fixtures"
import { batchKeys, defaults, schema, toInput } from "./upstream-form"

describe("defaults", () => {
  it("starts a new upstream in no group, at each group's first level", () => {
    const v = defaults(undefined, [group({ id: 1 }), group({ id: 2 })], (g) =>
      g === 1 ? 10 : 0
    )
    expect(v.groups).toEqual([
      { id: 1, on: false, priority: "10", weight: "2" },
      { id: 2, on: false, priority: "0", weight: "2" },
    ])
    expect(v.current).toBeNull()
    expect(v.enabled).toBe(true)
  })

  it("keeps an upstream's place in each of its groups", () => {
    const c = upstream({ groups: [{ id: 2, priority: -3, weight: 4 }] })
    const v = defaults(c, [group({ id: 1 }), group({ id: 2 })])
    expect(v.groups[1]).toEqual({
      id: 2,
      on: true,
      priority: "-3",
      weight: "4",
    })
    expect(toInput(v).groups).toEqual([{ id: 2, priority: -3, weight: 4 }])
  })

  it("shows an upstream's key by its hint, typed key empty", () => {
    const v = defaults(
      upstream({ key: key({ hint: "…wxyz" }), max_sessions: 3 })
    )
    expect(v.current).toBe("…wxyz")
    expect(v.key).toBe("")
    expect(v.max_sessions).toBe("3")
  })
})

describe("schema", () => {
  const ok = { ...defaults(upstream()), name: "main" }

  it("needs a key, typed or kept, and one unless a batch", () => {
    expect(schema.safeParse(ok).success).toBe(true)
    const none = { ...ok, current: null }
    const r = schema.safeParse(none)
    expect(r.error?.issues[0].path).toEqual(["key"])
    expect(schema.safeParse({ ...none, key: "sk-new" }).success).toBe(true)
    expect(schema.safeParse({ ...none, key: "sk-a\nsk-b" }).success).toBe(false)
    expect(
      schema.safeParse({ ...none, key: "sk-a\nsk-b", batch: true }).success
    ).toBe(true)
  })

  it("checks the address and numbers", () => {
    expect(
      schema.safeParse({ ...ok, base_url: "api.openai.com" }).success
    ).toBe(false)
    const inGroup = (priority: string, weight: string) => ({
      ...ok,
      groups: [{ id: 1, on: true, priority, weight }],
    })
    expect(schema.safeParse(inGroup("-5", "2")).success).toBe(true)
    expect(schema.safeParse(inGroup("0", "-1")).success).toBe(false)
    // A group the upstream is not in is not checked.
    expect(
      schema.safeParse({
        ...ok,
        groups: [{ id: 1, on: false, priority: "x", weight: "" }],
      }).success
    ).toBe(true)
    expect(schema.safeParse({ ...ok, max_concurrency: "x" }).success).toBe(
      false
    )
  })
})

describe("toInput", () => {
  it("sends a typed key, or none to keep the current one", () => {
    const v = defaults(upstream())
    expect(toInput(v).key).toBeNull()
    expect(toInput({ ...v, key: " sk-new " }).key).toBe("sk-new")
  })

  it("sends a batch's keys apart, one per line", () => {
    const v = { ...defaults(), key: "sk-a\nsk-b\n\n sk-c ", batch: true }
    expect(toInput(v).key).toBeNull()
    expect(batchKeys(v)).toEqual(["sk-a", "sk-b", "sk-c"])
  })

  it("sends blanks as null", () => {
    const input = toInput({ ...defaults(upstream()), proxy: " ", remark: "" })
    expect(input.proxy).toBeNull()
    expect(input.remark).toBeNull()
    expect(input.max_concurrency).toBeNull()
  })
})

describe("a new upstream from a group", () => {
  it("starts in that group only", () => {
    const v = defaults(
      undefined,
      [group({ id: 1 }), group({ id: 2 })],
      () => 0,
      2
    )
    expect(v.groups.map((g) => g.on)).toEqual([false, true])
  })
})
