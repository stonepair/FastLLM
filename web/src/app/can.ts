/**
 * What the signed-in person may do, mirroring `fastllm_core::access` so
 * the console hides what the server would refuse. The server still
 * decides: this only spares people buttons that cannot work.
 */

import { useQuery } from "@tanstack/react-query"

import { meQuery } from "@/api/session"
import type { Me } from "@/api/types"

export type Area =
  | "upstreams"
  | "accounts"
  | "api_keys"
  | "prices"
  | "logs"
  | "members"
  | "settings"

/** Whether the signed-in platform member may change `area`. */
export function useCanWrite(area: Area): boolean {
  const role = useQuery(meQuery).data?.platform_role
  switch (role) {
    case "owner":
      return true
    case "operator":
      return area === "accounts" || area === "api_keys" || area === "prices"
    default:
      return false
  }
}

/** Whether the signed-in platform member is an owner: the only ones who
 * read accounts' histories, which name the staff behind each change. */
export function useIsPlatformOwner(): boolean {
  return useQuery(meQuery).data?.platform_role === "owner"
}

/** What a customer does in their portal. */
export type PortalAction =
  | "seeAllApiKeys"
  | "writeOwnApiKeys"
  | "writeAllApiKeys"
  | "seeMembers"
  | "manageMembers"
  | "manageOwners"
  | "manageSettings"
  | "seeHistory"

/**
 * Whether `role` may do `action` in an account of `kind`, mirroring
 * `fastllm_core::access::account_allows`. A personal account has nobody
 * but its owner to see or manage.
 */
export function accountAllows(
  role: string | undefined,
  kind: string | undefined,
  action: PortalAction
) {
  if (
    kind === "personal" &&
    (action === "seeMembers" ||
      action === "manageMembers" ||
      action === "manageOwners" ||
      action === "seeHistory")
  )
    return false
  switch (role) {
    case "owner":
      return true
    case "admin":
      return action !== "manageOwners"
    case "member":
      return action === "writeOwnApiKeys" || action === "seeMembers"
    case "viewer":
      return action === "seeAllApiKeys" || action === "seeMembers"
    default:
      return false
  }
}

/** Whether the signed-in customer may do `action` in the account this
 * tab acts in. */
export function usePortalCan(action: PortalAction): boolean {
  const current = useQuery(meQuery).data?.current
  return current != null && accountAllows(current.role, current.kind, action)
}

/** Whether `me` is the platform's (the console) rather than a
 * customer's (the portal). */
export function isPlatform(me: Me): boolean {
  return me.platform_role !== null
}

export const AREAS: Area[] = [
  "upstreams",
  "accounts",
  "api_keys",
  "prices",
  "logs",
  "members",
  "settings",
]

/**
 * Whether the signed-in person's role may read or change `area` at all,
 * so a personal access token of theirs may be given it. Mirrors
 * `fastllm_core::access::{allowed, customer_can}`. A customer's access token is
 * for the account this tab acts in.
 */
export function useTokenGrants(): (area: Area, write: boolean) => boolean {
  const me = useQuery(meQuery).data
  return (area, write) => {
    if (!me) return false
    if (isPlatform(me)) {
      if (me.platform_role === "owner") return true
      if (me.platform_role === "operator")
        return write
          ? area === "accounts" || area === "api_keys" || area === "prices"
          : true
      return !write
    }
    const c = me.current
    if (!c) return false
    const can = (a: PortalAction) => accountAllows(c.role, c.kind, a)
    if (area === "api_keys") return write ? can("writeOwnApiKeys") : true
    if (area === "logs") return !write
    if (area === "members")
      return write ? can("manageMembers") : can("seeMembers")
    if (area === "settings") return write ? can("manageSettings") : true
    return false
  }
}
