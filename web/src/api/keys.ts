/**
 * Every cache key of the admin API's queries, and the refresh that
 * follows a change.
 *
 * Keys nest: refreshing `keys.users.all` also refreshes each account's
 * history, members and teams under it, and `keys.portal.all` everything
 * the portal shows.
 */

import type { QueryKey } from "@tanstack/react-query"

import { queryClient } from "@/lib/query-client"

export const keys = {
  setup: ["setup"],
  invite: (code: string) => ["invite", code],
  info: ["info"],
  me: ["me"],
  myAccount: ["me", "account"],
  accessTokens: ["me", "tokens"],
  signIns: ["me", "sessions"],
  /** One level's settings; the portal's nest under the portal's key. */
  settings: (level: "platform" | "account" | "me") =>
    level === "account"
      ? (["portal", "settings"] as const)
      : ([level === "me" ? "me" : "platform", "settings"] as const),
  upstreams: {
    all: ["upstreams"],
    tags: ["upstreams", "tags"],
    history: (id: number) => ["upstreams", id, "history"],
    usage: (id: number, hours: number) => ["upstreams", id, "usage", hours],
  },
  groups: {
    all: ["groups"],
    history: (id: number) => ["groups", id, "history"],
  },
  apiKeys: {
    all: ["api-keys"],
    history: (id: number) => ["api-keys", id, "history"],
    models: (id: number) => ["api-keys", id, "models"],
    usage: (id: number, hours: number) => ["api-keys", id, "usage", hours],
    /** The accounts or groups the list's filters search. */
    holders: (which: string, name?: string) => [
      "api-keys",
      "holders",
      which,
      name ?? "",
    ],
  },
  users: {
    all: ["users"],
    history: (id: number) => ["users", id, "history"],
    members: (id: number) => ["users", id, "members"],
    settings: (id: number) => ["users", id, "settings"],
    usage: (id: number, hours: number) => ["users", id, "usage", hours],
    paymentOrders: (id: number) => ["users", id, "payment-orders"],
  },
  /** Projects, in the console (`platform`) or the portal. */
  projects: {
    all: ["projects"],
    list: (side: string) => ["projects", side],
    one: (side: string, id: number) => ["projects", side, id],
    usage: (side: string, id: number, hours: number) => [
      "projects",
      side,
      id,
      "usage",
      hours,
    ],
    apiKeys: (side: string, id: number) => ["projects", side, id, "api-keys"],
    history: (id: number) => ["projects", "history", id],
  },
  orgs: {
    all: ["orgs"],
    teams: (id: number) => ["orgs", id, "teams"],
    admins: (id: number) => ["orgs", id, "admins"],
  },
  /** Account tags, which the platform sets. */
  accountTags: ["tags"],
  members: ["members"],
  redeemCodes: ["redeem-codes"],
  topUpPackages: ["top-up-packages"],
  syncKeys: ["sync-keys"],
  suppliers: {
    all: ["suppliers"],
    groups: (id: number) => ["suppliers", id, "groups"],
    upstreams: (
      id: number,
      group: string,
      q: string,
      offset: number,
      limit: number
    ) => ["suppliers", id, "groups", group, q, offset, limit],
  },
  subscriptions: {
    all: ["subscriptions"],
    group: (id: number) => ["subscriptions", id],
  },
  prices: ["prices"],
  priceSources: ["price-sources"],
  usage: (hours: number) => ["usage", hours],
  dailyUsage: (days: number) => ["usage", "daily", days],
  logs: (filters: object) => ["logs", "list", filters],
  logFacets: (filters: object) => ["logs", "facets", filters],
  logAccounts: (filters: object) => ["logs", "accounts", filters],
  audit: (filters: object) => ["audit", "list", filters],
  auditFacets: (filters: object) => ["audit", "facets", filters],
  auditActors: (filters: object) => ["audit", "actors", filters],
  spend: (params: object) => ["reports", "spend", params],
  portal: {
    all: ["portal"],
    account: ["portal", "account"],
    wallet: (account: number) => ["portal", "wallet", account],
    paymentOrders: (account: number) => ["portal", "payment-orders", account],
    /** Another of one's accounts, by id, for the new API key dialog. */
    accountIn: (id: number) => ["portal", "account", id],
    reach: (groups: readonly number[], account?: number) => [
      "portal",
      "reach",
      groups.join(","),
      account ?? "current",
    ],
    apiKeys: ["portal", "api-keys"],
    members: ["portal", "members"],
    invites: ["portal", "invites"],
    history: ["portal", "history"],
    logs: (filters: object) => ["portal", "logs", filters],
    spend: (params: object) => ["portal", "spend", params],
    dailyUsage: (days: number) => ["portal", "usage", "daily", days],
    orgs: ["portal", "orgs"],
    orgTeams: (id: number) => ["portal", "orgs", id, "teams"],
    orgAdmins: (id: number) => ["portal", "orgs", id, "admins"],
  },
} as const

export const modelPriceKeys = {
  group: [...keys.groups.all, "model-prices"],
  upstream: [...keys.upstreams.all, "model-prices"],
} as const

/**
 * Waits for `write`, then refreshes what it changed before handing back
 * its answer, so whoever awaits it sees the new data on screen.
 */
export async function changes<T>(
  write: Promise<T>,
  ...changed: QueryKey[]
): Promise<T> {
  const answer = await write
  await Promise.all(
    changed.map((queryKey) => queryClient.invalidateQueries({ queryKey }))
  )
  return answer
}
