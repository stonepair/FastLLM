/** The platform's own members: `crates/server/src/admin/members.rs`. */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import type {
  CreateMemberRequest,
  Member,
  MemberCandidate,
  UpdateMemberRequest,
} from "./types"

export const membersQuery = queryOptions({
  queryKey: keys.members,
  queryFn: ({ signal }) => api<Member[]>("/members", { signal }),
})

/** Logins in no account, which may be made admins as they are. */
export const memberCandidatesQuery = queryOptions({
  queryKey: [...keys.members, "candidates"],
  queryFn: ({ signal }) =>
    api<MemberCandidate[]>("/members/candidates", { signal }),
})

export const createMember = (body: CreateMemberRequest) =>
  changes(api<Member>("/members", { method: "POST", body }), keys.members)

/** Also refreshes the signed-in member, who may have changed their own role. */
export const updateMember = (id: number, body: UpdateMemberRequest) =>
  changes(
    api<Member>(`/members/${id}`, { method: "PATCH", body }),
    keys.members,
    keys.me
  )

export const deleteMember = (id: number) =>
  changes(api<void>(`/members/${id}`, { method: "DELETE" }), keys.members)
