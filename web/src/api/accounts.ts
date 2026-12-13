/**
 * Customer accounts, as the platform manages them, with their members;
 * the same members as a customer sees them in the portal, and the
 * invitations that bring people in. `crates/server/src/admin/users.rs`,
 * `account_members.rs`, `invites.rs` and `portal.rs`.
 */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import { pages } from "./logs"
import type {
  AcceptInviteRequest,
  AccountMember,
  AuditEntryView,
  CreateAccountMemberRequest,
  CreatedInviteResponse,
  CreateInviteRequest,
  CreateUserRequest,
  Invite,
  InvitePreview,
  LoginCheck,
  SuggestedLogin,
  TagKey,
  UpdateAccountMemberRequest,
  UpdateUserRequest,
  UsageReportView,
  User,
} from "./types"

export const usersQuery = queryOptions({
  queryKey: keys.users.all,
  queryFn: ({ signal }) => api<User[]>("/users", { signal }),
})

/** An account's audit history, newest first. */
/** An account's changes, for platform owners. */
export const userHistoryQuery = (id: number) =>
  pages<AuditEntryView>(keys.users.history(id), `/users/${id}/history`, {})

/** A team's changes, for its owners and admins in the portal: without
 * the platform's own notes or who on its staff made them. */
export const teamHistoryQuery = (account: number) =>
  pages<AuditEntryView>(
    [...keys.portal.history, account],
    "/portal/history",
    {},
    account
  )

/** The requests billed to an account over the last `hours`. */
export const accountUsageQuery = (id: number, hours: number) =>
  queryOptions({
    queryKey: keys.users.usage(id, hours),
    queryFn: ({ signal }) =>
      api<UsageReportView>(`/users/${id}/usage`, {
        query: { hours },
        signal,
      }),
  })

/** A fresh username nobody has and a first password, for a new
 * account's owner. Never cached: it holds a password. */
export const suggestLogin = (prefixes: string[] = []) =>
  api<SuggestedLogin>("/logins/suggest", {
    query: { prefixes: prefixes.join(",") },
  })

/** Whether a username is free (well formed, and nobody has it). */
export const checkLogin = (username: string, signal?: AbortSignal) =>
  api<LoginCheck>("/logins/check", { query: { username }, signal })

export const createUser = (body: CreateUserRequest) =>
  changes(api<User>("/users", { method: "POST", body }), keys.users.all)

/** Groups taken from an account are unbound from its API keys, and its tags
 * are suggestions elsewhere. */
export const updateUser = (id: number, body: UpdateUserRequest) =>
  changes(
    api<User>(`/users/${id}`, { method: "PATCH", body }),
    keys.users.all,
    keys.apiKeys.all,
    keys.accountTags,
    ...(body.org_id !== undefined
      ? [
          keys.orgs.all,
          keys.portal.orgs,
          keys.portal.account,
          keys.projects.all,
          keys.me,
        ]
      : [])
  )

export const deleteUser = (id: number) =>
  changes(
    api<void>(`/users/${id}`, { method: "DELETE" }),
    keys.users.all,
    keys.apiKeys.all
  )

// ---------------------------------------------------------------------------
// Members, on the platform or in the portal
// ---------------------------------------------------------------------------

/** Where an account's members live: the platform's view, or the
 * portal's for one of the signed-in person's accounts (`account`; this
 * tab's when left out). */
export type MembersBase =
  | { kind: "platform"; account: number }
  | { kind: "portal"; account?: number }
  /** A team in an organization one runs, managed as its admin. */
  | { kind: "org"; org: number; account: number }

const membersPath = (b: MembersBase) =>
  b.kind === "platform"
    ? `/users/${b.account}/members`
    : b.kind === "org"
      ? `/portal/orgs/${b.org}/teams/${b.account}/members`
      : "/portal/members"

/** The portal account a request acts in, if not this tab's. */
export const inAccount = (b: MembersBase) =>
  b.kind === "portal" ? b.account : undefined

const membersKey = (b: MembersBase) =>
  b.kind === "platform"
    ? keys.users.members(b.account)
    : b.kind === "org"
      ? [...keys.portal.orgTeams(b.org), b.account, "members"]
      : [...keys.portal.members, b.account ?? "current"]

export const accountMembersQuery = (b: MembersBase) =>
  queryOptions({
    queryKey: membersKey(b),
    queryFn: ({ signal }) =>
      api<AccountMember[]>(membersPath(b), { signal, account: inAccount(b) }),
  })

/** Accounts and the portal count members and show their spending. */
const memberChanged = (b: MembersBase) => [
  membersKey(b),
  keys.users.all,
  keys.portal.account,
  ...(b.kind === "org" ? [keys.portal.orgTeams(b.org)] : []),
]

export const createAccountMember = (
  b: MembersBase,
  body: CreateAccountMemberRequest
) =>
  changes(
    api<AccountMember>(membersPath(b), {
      method: "POST",
      body,
      account: inAccount(b),
    }),
    ...memberChanged(b)
  )

export const updateAccountMember = (
  b: MembersBase,
  id: number,
  body: UpdateAccountMemberRequest
) =>
  changes(
    api<AccountMember>(`${membersPath(b)}/${id}`, {
      method: "PATCH",
      body,
      account: inAccount(b),
    }),
    ...memberChanged(b)
  )

/** A removed member's API keys are disabled. */
export const deleteAccountMember = (b: MembersBase, id: number) =>
  changes(
    api<void>(`${membersPath(b)}/${id}`, {
      method: "DELETE",
      account: inAccount(b),
    }),
    ...memberChanged(b),
    keys.apiKeys.all,
    keys.portal.all
  )

/** Account tag keys and values in use, which the platform sets. */
export const tagKeysQuery = queryOptions({
  queryKey: keys.accountTags,
  queryFn: ({ signal }) => api<TagKey[]>("/tags", { signal }),
})

// ---------------------------------------------------------------------------
// Invitations to team accounts
// ---------------------------------------------------------------------------

/** A portal account's invitations: `account`'s, else this tab's. */
export const portalInvitesQuery = (account?: number) =>
  queryOptions({
    queryKey: [...keys.portal.invites, account ?? "current"],
    queryFn: ({ signal }) =>
      api<Invite[]>("/portal/invites", { signal, account }),
  })

export const createInvite = (b: MembersBase, body: CreateInviteRequest) =>
  changes(
    api<CreatedInviteResponse>(
      b.kind === "platform" ? `/users/${b.account}/invites` : "/portal/invites",
      { method: "POST", body, account: inAccount(b) }
    ),
    keys.portal.invites
  )

export const revokeInvite = (id: number, account?: number) =>
  changes(
    api<void>(`/portal/invites/${id}`, { method: "DELETE", account }),
    keys.portal.invites
  )

/** What an invitation offers; needs no sign-in. */
export const invitePreviewQuery = (code: string) =>
  queryOptions({
    queryKey: keys.invite(code),
    queryFn: ({ signal }) =>
      api<InvitePreview>(`/invites/${encodeURIComponent(code)}`, { signal }),
    retry: false,
  })

/** Accepts: signed in with no body, else with a new login. */
export const acceptInvite = (code: string, body?: AcceptInviteRequest) =>
  api<{ account_id: number } | undefined>(
    `/invites/${encodeURIComponent(code)}`,
    { method: "POST", body: body ?? {} }
  )

/** Leaves the account this tab acts in. */
export const leaveAccount = () =>
  changes(api<void>("/portal/membership", { method: "DELETE" }), keys.me)
