/** API keys, as the platform manages them: `crates/server/src/admin/api_keys.rs`. */

import {
  infiniteQueryOptions,
  keepPreviousData,
  queryOptions,
} from "@tanstack/react-query"

import { api } from "./client"
import type { ApiKeyModels } from "./api-key-models"
import { changes, keys } from "./keys"
import { pages } from "./logs"
import type {
  ApiKey,
  ApiKeyHolder,
  AuditEntryView,
  CreateApiKeyRequest,
  CreatedApiKeyResponse,
  ApiKeySecret,
  UsageReportView,
  UpdateApiKeyRequest,
} from "./types"

export const apiKeysQuery = queryOptions({
  queryKey: keys.apiKeys.all,
  queryFn: ({ signal }) => api<ApiKey[]>("/api-keys", { signal }),
})

export const apiKeyModelsQuery = (id: number) =>
  queryOptions({
    queryKey: keys.apiKeys.models(id),
    queryFn: ({ signal }) =>
      api<ApiKeyModels>(`/api-keys/${id}/models`, { signal }),
    refetchOnMount: "always",
  })

/** How many accounts or groups a filter search asks for at a time. */
const HOLDERS_PAGE = 20

/** Accounts API keys are billed to (`which` = `accounts`), or groups they
 * are bound to (`groups`), whose name contains `name`, most API keys
 * first, a page at a time as the list scrolls. */
export const apiKeyHoldersQuery = (
  which: "accounts" | "groups",
  name?: string
) =>
  infiniteQueryOptions({
    queryKey: keys.apiKeys.holders(which, name),
    queryFn: ({ signal, pageParam }) =>
      api<ApiKeyHolder[]>(`/api-keys/${which}`, {
        query: { name, offset: pageParam, limit: HOLDERS_PAGE },
        signal,
      }),
    initialPageParam: 0,
    getNextPageParam: (last, all) =>
      last.length < HOLDERS_PAGE ? undefined : all.length * HOLDERS_PAGE,
    placeholderData: keepPreviousData,
  })

/** One API key's usage over the last `hours`: per model, per day, and
 * its latencies. */
export const apiKeyUsageQuery = (id: number, hours: number) =>
  queryOptions({
    queryKey: keys.apiKeys.usage(id, hours),
    queryFn: ({ signal }) =>
      api<UsageReportView>(`/api-keys/${id}/usage`, {
        query: { hours },
        signal,
      }),
  })

/** An API key's audit history, newest first. */
export const apiKeyHistoryQuery = (id: number) =>
  pages<AuditEntryView>(keys.apiKeys.history(id), "/audit", {
    type: "api_key",
    id,
  })

// Groups count the API keys limited to them.

export const createApiKey = (body: CreateApiKeyRequest) =>
  changes(
    api<CreatedApiKeyResponse>("/api-keys", { method: "POST", body }),
    keys.apiKeys.all,
    keys.groups.all
  )

export const updateApiKey = (id: number, body: UpdateApiKeyRequest) =>
  changes(
    api<ApiKey>(`/api-keys/${id}`, { method: "PATCH", body }),
    keys.apiKeys.all,
    keys.groups.all
  )

export const deleteApiKey = (id: number) =>
  changes(
    api<void>(`/api-keys/${id}`, { method: "DELETE" }),
    keys.apiKeys.all,
    keys.groups.all
  )

/** A API key's full secret, to copy; `null` for one made before secrets were
 * kept. Audited on the server. */
export const apiKeySecret = (id: number, signal?: AbortSignal) =>
  api<ApiKeySecret>(`/api-keys/${id}/secret`, { method: "POST", signal })

/** Gives an API key a new key; the old one stops working. */
export const regenerateApiKey = (id: number) =>
  changes(
    api<CreatedApiKeyResponse>(`/api-keys/${id}/regenerate`, {
      method: "POST",
    }),
    keys.apiKeys.all
  )
