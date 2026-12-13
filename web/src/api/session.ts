/**
 * Signing in and out, the first-run setup, and the signed-in member:
 * `crates/server/src/admin/mod.rs`, `members.rs` and `access.rs`.
 */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import type {
  AccessToken,
  CreateAccessTokenRequest,
  CreatedAccessTokenResponse,
  Info,
  LoginSession,
  LoginRequest,
  CreateAccountRequest,
  Me,
  MeMembership,
  MyAccount,
  SetupRequest,
  SetupState,
  SignupRequest,
  UpdateMeRequest,
} from "./types"

/** Whether the console still needs its first administrator. */
export const setupQuery = queryOptions({
  queryKey: keys.setup,
  queryFn: ({ signal }) => api<SetupState>("/setup", { signal }),
})

/** Creates the first administrator, an owner, and signs them in. */
export const setup = (body: SetupRequest) =>
  api<void>("/setup", { method: "POST", body })

/** Starts a session with a member's username and password. */
export const login = (body: LoginRequest) =>
  api<void>("/session", { method: "POST", body })

export const logout = () => api<void>("/session", { method: "DELETE" })

/** Signs up: a new login with a personal account, signed in. */
export const signup = (body: SignupRequest) =>
  api<void>("/signup", { method: "POST", body })

/** An account of one's own; the person becomes its owner. */
export const createMyAccount = (body: CreateAccountRequest) =>
  changes(api<MeMembership>("/me/accounts", { method: "POST", body }), keys.me)

export const infoQuery = queryOptions({
  queryKey: keys.info,
  queryFn: ({ signal }) => api<Info>("/info", { signal }),
})

/** The same, polled for the header's live status. */
export const gatewayStatusQuery = queryOptions({
  ...infoQuery,
  refetchInterval: 15_000,
})

/** Who is signed in, every account they are in, and the one this tab
 * acts in (`current`). */
export const meQuery = queryOptions({
  queryKey: keys.me,
  queryFn: ({ signal }) => api<Me>("/me", { signal }),
  staleTime: 60_000,
})

/** The account the signed-in person pays from: an admin's own, or the
 * customer account this tab acts in. Anyone may read their own. */
export const myAccountQuery = queryOptions({
  queryKey: keys.myAccount,
  queryFn: ({ signal }) => api<MyAccount>("/me/account", { signal }),
  // The header shows it on every page: kept fresh, not refetched per page.
  staleTime: 30_000,
})

/** One's own display name or password (a new one needs the current). */
export const updateMe = (body: UpdateMeRequest) =>
  changes(api<void>("/me", { method: "PATCH", body }), keys.me, keys.signIns)

/** The signed-in member's personal access tokens. */
export const accessTokensQuery = queryOptions({
  queryKey: keys.accessTokens,
  queryFn: ({ signal }) => api<AccessToken[]>("/me/tokens", { signal }),
})

export const createAccessToken = (body: CreateAccessTokenRequest) =>
  changes(
    api<CreatedAccessTokenResponse>("/me/tokens", { method: "POST", body }),
    keys.accessTokens
  )

export const deleteAccessToken = (id: number) =>
  changes(
    api<void>(`/me/tokens/${id}`, { method: "DELETE" }),
    keys.accessTokens
  )

/** Where the signed-in person is signed in to the console. */
export const signInsQuery = queryOptions({
  queryKey: keys.signIns,
  queryFn: ({ signal }) => api<LoginSession[]>("/me/sessions", { signal }),
})

/** Signs one device out. */
export const endSignIn = (id: number) =>
  changes(api<void>(`/me/sessions/${id}`, { method: "DELETE" }), keys.signIns)

/** Signs out every device but this one. */
export const endOtherSignIns = () =>
  changes(
    api<{ ended: number }>("/me/sessions", { method: "DELETE" }),
    keys.signIns
  )
