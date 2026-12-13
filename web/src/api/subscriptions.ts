/** Group subscriptions: `crates/server/src/admin/subscriptions.rs`. */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import type {
  CreateSubscriptionRequest,
  RunResult,
  Subscription,
  UpdateSubscriptionRequest,
} from "./types"

/** The frequencies offered, in seconds. */
export const INTERVALS = [900, 3600, 21600, 86400] as const

/** Group `group`'s subscriptions. */
export const subscriptionsQuery = (group: number) =>
  queryOptions({
    queryKey: keys.subscriptions.group(group),
    queryFn: ({ signal }) =>
      api<Subscription[]>(`/subscriptions?group=${group}`, { signal }),
  })

export const createSubscription = (body: CreateSubscriptionRequest) =>
  changes(
    api<Subscription>("/subscriptions", { method: "POST", body }),
    keys.subscriptions.all
  )

export const updateSubscription = (
  id: number,
  body: UpdateSubscriptionRequest
) =>
  changes(
    api<Subscription>(`/subscriptions/${id}`, { method: "PATCH", body }),
    keys.subscriptions.all
  )

export const deleteSubscription = (id: number) =>
  changes(
    api<void>(`/subscriptions/${id}`, { method: "DELETE" }),
    keys.subscriptions.all
  )

/** Runs subscription `id` now. */
export const runSubscription = (id: number) =>
  changes(
    api<RunResult>(`/subscriptions/${id}/run`, { method: "POST" }),
    keys.subscriptions.all,
    keys.suppliers.all,
    keys.upstreams.all,
    keys.groups.all
  )
