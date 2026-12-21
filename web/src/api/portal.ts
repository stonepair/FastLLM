/**
 * What a customer member sees in the portal: their account and its
 * API keys. `crates/server/src/admin/portal.rs`. Members and teams are in
 * `accounts.ts`, shared with the platform's view.
 */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import type { ApiKeyModels } from "./api-key-models"
import { changes, keys } from "./keys"
import type {
  PortalModelPrice,
  ApiKey,
  CreatedApiKeyResponse,
  DailyUsageReport,
  PortalAccount,
  PortalCreateApiKeyRequest,
  PortalUpdateApiKeyRequest,
  ApiKeySecret,
  SuggestedMemberLogin,
  LoginCheck,
} from "./types"

/** The account's usage per day and model, for its overview. */
export const portalDailyUsageQuery = (days: number) =>
  queryOptions({
    queryKey: keys.portal.dailyUsage(days),
    queryFn: ({ signal }) =>
      api<DailyUsageReport>("/portal/usage/daily", {
        query: { days },
        signal,
      }),
  })

export const portalAccountQuery = queryOptions({
  queryKey: keys.portal.account,
  queryFn: ({ signal }) => api<PortalAccount>("/portal/account", { signal }),
})

/** Another account one is in (`account`), for an API key made there:
 * its groups. */
export const portalAccountInQuery = (account: number) =>
  queryOptions({
    queryKey: keys.portal.accountIn(account),
    queryFn: ({ signal }) =>
      api<PortalAccount>("/portal/account", { signal, account }),
  })

/** What an API key bound to `groups` would pay per model, before it is
 * made; in `account` when given, else this tab's. */
export const portalReachQuery = (groups: readonly number[], account?: number) =>
  queryOptions({
    queryKey: keys.portal.reach(groups, account),
    queryFn: ({ signal }) =>
      api<PortalModelPrice[]>("/portal/reach", {
        query: { groups: groups.join(",") },
        signal,
        account,
      }),
    enabled: groups.length > 0,
  })

export const portalApiKeysQuery = queryOptions({
  queryKey: keys.portal.apiKeys,
  queryFn: ({ signal }) => api<ApiKey[]>("/portal/api-keys", { signal }),
})

export const portalApiKeyModelsQuery = (id: number, account: number) =>
  queryOptions({
    queryKey: [...keys.portal.apiKeys, id, "models", account],
    queryFn: ({ signal }) =>
      api<ApiKeyModels>(`/portal/api-keys/${id}/models`, { signal, account }),
    refetchOnMount: "always",
  })

// The account's overview counts API keys and their spending.

/** A new API key, in `account` when given (another account one is in),
 * else this tab's. */
export const createPortalApiKey = (
  body: PortalCreateApiKeyRequest,
  account?: number
) =>
  changes(
    api<CreatedApiKeyResponse>("/portal/api-keys", {
      method: "POST",
      body,
      account,
    }),
    keys.portal.all
  )

export const updatePortalApiKey = (
  id: number,
  body: PortalUpdateApiKeyRequest
) =>
  changes(
    api<ApiKey>(`/portal/api-keys/${id}`, { method: "PATCH", body }),
    keys.portal.all
  )

export const deletePortalApiKey = (id: number) =>
  changes(
    api<void>(`/portal/api-keys/${id}`, { method: "DELETE" }),
    keys.portal.all
  )

/** One of the account's API keys, copied again (see `apiKeySecret`). */
export const portalApiKeySecret = (id: number) =>
  api<ApiKeySecret>(`/portal/api-keys/${id}/secret`, { method: "POST" })

/** Gives one of the account's API keys a new key (see `regenerateApiKey`). */
export const regeneratePortalApiKey = (id: number) =>
  changes(
    api<CreatedApiKeyResponse>(`/portal/api-keys/${id}/regenerate`, {
      method: "POST",
    }),
    keys.portal.apiKeys
  )

/** A free username and a fresh password for someone a team adds. */
export const suggestMemberLogin = (account?: number, org?: number) =>
  api<SuggestedMemberLogin>(
    org === undefined
      ? "/portal/logins/suggest"
      : `/portal/orgs/${org}/logins/suggest`,
    { account }
  )

/** Whether `username` is free, for the add form. */
export const checkMemberLogin = (
  username: string,
  signal?: AbortSignal,
  account?: number,
  org?: number
) =>
  api<LoginCheck>(
    org === undefined
      ? "/portal/logins/check"
      : `/portal/orgs/${org}/logins/check`,
    {
      query: { username },
      signal,
      account,
    }
  )
