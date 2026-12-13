/**
 * What an API key's state is, as one word, and the filters of the API key
 * list. Shared by the platform's list and its summary tiles.
 */

import type { ApiKey } from "@/api/types"

/**
 * One status per API key, the first that applies (after litellm's key
 * status): turned off, past its expiry, without an upstream, out of its
 * spend limit or period quota, else active.
 */
export const STATUSES = [
  "active",
  "limited",
  "noUpstreams",
  "expired",
  "disabled",
] as const
export type Status = (typeof STATUSES)[number]

export function statusOf(tk: ApiKey, now: number): Status {
  if (!tk.enabled) return "disabled"
  if (tk.expires_at !== null && tk.expires_at * 1000 <= now) return "expired"
  if (tk.groups.length === 0) return "noUpstreams"
  if (
    (tk.spend_limit !== null && tk.spent >= tk.spend_limit) ||
    (tk.period_quota !== null && tk.period_spent >= tk.period_quota)
  )
    return "limited"
  return "active"
}

/** Statuses that keep the API key from serving requests. */
export const BLOCKED: ReadonlySet<Status> = new Set([
  "limited",
  "noUpstreams",
  "expired",
])

/** Tones of the status badge. */
export const TONE: Record<Status, string> = {
  active: "tone-success",
  limited: "tone-warning",
  noUpstreams: "tone-danger",
  expired: "tone-danger",
  disabled: "tone-neutral",
}

export type ApiKeyFilters = {
  q: string
  status: Set<string>
  /** Account ids as strings. */
  account: Set<string>
  group: Set<string>
}

export const NO_FILTERS: ApiKeyFilters = {
  q: "",
  status: new Set(),
  account: new Set(),
  group: new Set(),
}

/** The account filter's value for `tk`. */
export const accountKey = (tk: ApiKey) => String(tk.user_id)

/** Whether `tk` passes every filter but `except`. */
export function matches(
  tk: ApiKey,
  f: ApiKeyFilters,
  now: number,
  except?: keyof ApiKeyFilters
): boolean {
  if (
    except !== "status" &&
    f.status.size > 0 &&
    !f.status.has(statusOf(tk, now))
  )
    return false
  if (
    except !== "account" &&
    f.account.size > 0 &&
    !f.account.has(accountKey(tk))
  )
    return false
  if (
    except !== "group" &&
    f.group.size > 0 &&
    !tk.groups.some((g) => f.group.has(String(g)))
  )
    return false
  const q = f.q.trim().toLowerCase()
  return (
    !q || tk.name.toLowerCase().includes(q) || tk.hint.toLowerCase().includes(q)
  )
}
