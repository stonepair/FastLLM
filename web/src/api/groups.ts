/** Upstream groups: `crates/server/src/admin/groups.rs`. */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import { pages } from "./logs"
import type {
  AuditEntryView,
  ClaudeApprovalSettings,
  Group,
  CreateGroupRequest,
  UpdateGroupRequest,
} from "./types"

export const groupsQuery = queryOptions({
  queryKey: keys.groups.all,
  queryFn: ({ signal }) => api<Group[]>("/groups", { signal }),
})

/** A group's audit history, newest first, a page at a time. */
export const groupHistoryQuery = (id: number) =>
  pages<AuditEntryView>(keys.groups.history(id), "/audit", {
    type: "group",
    id,
  })

// Upstreams list the groups they are in.

export const createGroup = (body: CreateGroupRequest) =>
  changes(
    api<Group>("/groups", { method: "POST", body }),
    keys.groups.all,
    keys.upstreams.all
  )

export const updateGroup = (id: number, body: UpdateGroupRequest) =>
  changes(
    api<Group>(`/groups/${id}`, { method: "PATCH", body }),
    keys.groups.all,
    keys.upstreams.all
  )

export const updateClaudeApproval = (
  id: number,
  body: ClaudeApprovalSettings
) =>
  changes(
    api<Group>(`/groups/${id}/claude-approval`, { method: "PUT", body }),
    keys.groups.all
  )

/** `force` deletes a group API keys are limited to; they lose it. */
export const deleteGroup = (id: number, force = false) =>
  changes(
    api<void>(`/groups/${id}`, {
      method: "DELETE",
      query: { force: force || undefined },
    }),
    keys.groups.all,
    keys.upstreams.all,
    keys.apiKeys.all
  )
