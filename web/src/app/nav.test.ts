import { describe, expect, it } from "vitest"

import { navItemFor, teamIds } from "./nav"

describe("navItemFor", () => {
  const teams = teamIds([
    { sid: "acc_team000001", kind: "team" },
    { sid: "acc_person0001", kind: "personal" },
  ])

  it("puts a team's pages under teams", () => {
    expect(navItemFor("/users/acc_team000001", undefined, teams)?.key).toBe(
      "teams"
    )
    expect(
      navItemFor("/users/acc_team000001/edit", undefined, teams)?.key
    ).toBe("teams")
  })

  it("keeps a personal account's pages under accounts", () => {
    expect(navItemFor("/users/acc_person0001", undefined, teams)?.key).toBe(
      "users"
    )
    expect(navItemFor("/users/new", undefined, teams)?.key).toBe("users")
  })
})
