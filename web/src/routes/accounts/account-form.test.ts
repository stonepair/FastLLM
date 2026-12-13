import { describe, expect, it } from "vitest"

import type { User } from "@/api/types"
import {
  billingSwitch,
  defaults,
  schema,
  toUpdate,
  type Values,
} from "./account-form"

const values = (over: Partial<Values> = {}): Values => ({
  ...defaults(),
  name: "Acme",
  ...over,
})

describe("schema", () => {
  it("needs a period quota once a period is picked", () => {
    const r = schema(false).safeParse(values({ period: "month" }))
    expect(r.success).toBe(false)
    expect(r.error?.issues[0].path).toEqual(["periodQuota"])
    expect(
      schema(false).safeParse(values({ period: "month", periodQuota: "30" }))
        .success
    ).toBe(true)
  })

  it("needs an owner login only when creating", () => {
    expect(schema(false).safeParse(values()).success).toBe(true)
    const r = schema(true).safeParse(values())
    expect(r.error?.issues.map((i) => i.path[0])).toEqual([
      "ownerUsername",
      "ownerPassword",
    ])
  })

  it("rejects amounts with too many decimals", () => {
    expect(
      schema(false).safeParse(values({ quota: "1.0000001" })).success
    ).toBe(false)
  })
})

describe("toUpdate", () => {
  it("turns typed dollars and blanks into the API's values", () => {
    const u = toUpdate(
      values({
        quota: "200",
        period: "month",
        periodQuota: "30.5",
        rpmLimit: "",
        tpmLimit: "1000",
        remark: "  ",
        tags: [
          { key: " tier ", value: "gold" },
          { key: "", value: "" },
        ],
      })
    )
    expect(u).toMatchObject({
      quota: 200_000_000,
      period_quota: { period: "month", quota: 30_500_000 },
      rpm_limit: null,
      tpm_limit: 1000,
      remark: null,
      tags: [{ key: "tier", value: "gold" }],
    })
  })

  it("sets a member limit only for teams", () => {
    expect(toUpdate(values({ memberLimit: "5" }))).not.toHaveProperty(
      "member_limit"
    )
    expect(
      toUpdate(values({ kind: "team", memberLimit: "5" })).member_limit
    ).toBe(5)
  })

  it("never changes an account's kind", () => {
    const personal = { kind: "personal" } as User
    expect(toUpdate(values({ kind: "team" }), personal)).not.toHaveProperty(
      "kind"
    )
  })

  it("sends a team's organization only when it changed", () => {
    const inAcme = { kind: "team", org: { id: 3, name: "Acme" } } as User
    const alone = { kind: "team", org: null } as User
    const team = (org: string) => values({ kind: "team", org })
    expect(toUpdate(team("3"), inAcme)).not.toHaveProperty("org_id")
    expect(toUpdate(team("7"), inAcme).org_id).toBe(7)
    expect(toUpdate(team(""), inAcme).org_id).toBeNull()
    expect(toUpdate(team("3"), alone).org_id).toBe(3)
    expect(toUpdate(team(""), alone)).not.toHaveProperty("org_id")
  })
})

describe("billingSwitch", () => {
  const acct = (billing: string, balance: number) => ({ billing, balance })

  it("says what the balance means on the other side", () => {
    expect(billingSwitch(acct("postpaid", -2_500_000), "prepaid")).toEqual({
      kind: "blocked",
      owed: 2_500_000,
    })
    expect(billingSwitch(acct("postpaid", 0), "prepaid")).toEqual({
      kind: "blocked",
      owed: 0,
    })
    expect(billingSwitch(acct("prepaid", 3_000_000), "postpaid")).toEqual({
      kind: "credit",
      left: 3_000_000,
    })
  })

  it("has nothing to say without a switch or a balance that matters", () => {
    expect(billingSwitch(undefined, "prepaid").kind).toBe("none")
    expect(billingSwitch(acct("prepaid", -5), "prepaid").kind).toBe("none")
    expect(billingSwitch(acct("postpaid", 4), "prepaid").kind).toBe("none")
    expect(billingSwitch(acct("prepaid", -5), "postpaid").kind).toBe("none")
  })
})

describe("toUpdate on a billing switch", () => {
  const account = { billing: "postpaid", balance: -1_000_000 } as User

  it("pays in what was typed with the switch", () => {
    const v = values({ billing: "prepaid", balance: "5" })
    expect(toUpdate(v, account).add_balance).toBe(5_000_000)
  })

  it("pays in nothing without a switch or an amount", () => {
    expect(
      toUpdate(values({ billing: "postpaid", balance: "5" }), account)
        .add_balance
    ).toBeUndefined()
    expect(
      toUpdate(values({ billing: "prepaid" }), account).add_balance
    ).toBeUndefined()
  })
})
