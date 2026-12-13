/** Distribution keys: `crates/server/src/admin/sync_keys.rs`. */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import type {
  CreateSyncKeyRequest,
  CreatedSyncKey,
  SyncKey,
  UpdateSyncKeyRequest,
} from "./types"

export const syncKeysQuery = queryOptions({
  queryKey: keys.syncKeys,
  queryFn: ({ signal }) => api<SyncKey[]>("/sync-keys", { signal }),
})

export const createSyncKey = (body: CreateSyncKeyRequest) =>
  changes(
    api<CreatedSyncKey>("/sync-keys", { method: "POST", body }),
    keys.syncKeys
  )

export const updateSyncKey = (id: number, body: UpdateSyncKeyRequest) =>
  changes(
    api<SyncKey>(`/sync-keys/${id}`, { method: "PATCH", body }),
    keys.syncKeys
  )

export const deleteSyncKey = (id: number) =>
  changes(api<void>(`/sync-keys/${id}`, { method: "DELETE" }), keys.syncKeys)
