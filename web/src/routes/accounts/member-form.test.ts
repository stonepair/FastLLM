import { describe, expect, it } from "vitest"

import { inviteSchema, memberSchema } from "./member-form"

const member = {
  username: "alice",
  displayName: "",
  password: "",
  role: "member" as const,
  period: "none" as const,
  periodQuota: "",
  quota: "",
}

describe("memberSchema", () => {
  it("adds an existing login without a password", () => {
    expect(memberSchema(true).safeParse(member).success).toBe(true)
  })

  it("checks a new password's length", () => {
    expect(
      memberSchema(true).safeParse({ ...member, password: "short" }).success
    ).toBe(false)
  })

  it("needs a period's amount", () => {
    const r = memberSchema(false).safeParse({ ...member, period: "week" })
    expect(r.error?.issues[0].path).toEqual(["periodQuota"])
  })
})

describe("inviteSchema", () => {
  it("takes a role and an optional quota", () => {
    const ok = { role: "viewer", period: "none", periodQuota: "", quota: "5" }
    expect(inviteSchema.safeParse(ok).success).toBe(true)
    expect(inviteSchema.safeParse({ ...ok, role: "root" }).success).toBe(false)
    expect(inviteSchema.safeParse({ ...ok, quota: "-5" }).success).toBe(false)
  })
})
