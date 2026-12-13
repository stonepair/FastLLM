/**
 * Client for the gateway's admin API (`/api/admin`, see
 * `crates/server/src/admin`). Same origin in production; Vite proxies
 * `/api` to the gateway in development.
 *
 * Auth lives in two `HttpOnly` cookies set by the server: a short-lived
 * access token sent with every request, and a refresh token that only
 * `/api/admin/session` sees. Page scripts can read neither. When the
 * access token expires, a request gets 401 `unauthorized`; the client then
 * refreshes once and retries. 401 `session_expired` means the login is
 * over and the user must sign in again. See `refreshSession` for how
 * concurrent refreshes from several tabs are reconciled.
 *
 * Pages do not call this directly: each resource has its module in
 * `src/api/` with its queries and the requests that change it.
 */

import type { ErrorBody } from "./types"

const BASE = "/api/admin"

/**
 * The customer account this tab acts in, sent with every request in
 * `X-Fastllm-Account`. Per tab (sessionStorage), so tabs can be in
 * different accounts at once; the last choice is also kept in
 * localStorage as the default for new tabs.
 */
const ACCOUNT_KEY = "fastllm.account"

export function currentAccount(): number | null {
  const v =
    sessionStorage.getItem(ACCOUNT_KEY) ?? localStorage.getItem(ACCOUNT_KEY)
  const n = v === null ? NaN : Number(v)
  return Number.isInteger(n) ? n : null
}

export function setCurrentAccount(id: number | null) {
  if (id === null) {
    sessionStorage.removeItem(ACCOUNT_KEY)
    return
  }
  sessionStorage.setItem(ACCOUNT_KEY, String(id))
  localStorage.setItem(ACCOUNT_KEY, String(id))
}

/** Error body returned by the admin API. */
export class ApiError extends Error {
  readonly status: number
  readonly code: string

  constructor(status: number, code: string, message: string) {
    super(message)
    this.name = "ApiError"
    this.status = status
    this.code = code
  }

  /** The user has to sign in (again). */
  get needsLogin(): boolean {
    return this.status === 401
  }
}

/** Query string values; `undefined`, `null` and `""` are left out. */
type QueryValue = string | number | boolean | null | undefined
/** A list is sent as the key repeated: `?type=a&type=b`. */
export type Query = Record<string, QueryValue | readonly QueryValue[]>

export type Request = {
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
  /** Sent as JSON. */
  body?: unknown
  query?: Query
  /** Cancels the request, e.g. when the query that made it is dropped. */
  signal?: AbortSignal
  /** The customer account to act in, instead of this tab's: for making
   * an API key in another account one is in. */
  account?: number
}

/** `path` with `query` appended. */
export function withQuery(path: string, query?: Query): string {
  const q = new URLSearchParams()
  for (const [k, value] of Object.entries(query ?? {}))
    for (const v of Array.isArray(value) ? value : [value])
      if (v !== undefined && v !== null && v !== "") q.append(k, String(v))
  const s = q.toString()
  return s ? `${path}?${s}` : path
}

/** Where `path` is served from, for links (a CSV download). */
export const href = (path: string, query?: Query) =>
  `${BASE}${withQuery(path, query)}`

function send(path: string, r: Request): Promise<Response> {
  const headers = new Headers()
  if (r.body !== undefined) headers.set("Content-Type", "application/json")
  const account = r.account ?? currentAccount()
  if (account !== null) headers.set("X-Fastllm-Account", String(account))
  return fetch(href(path, r.query), {
    method: r.method ?? "GET",
    headers,
    body: r.body === undefined ? undefined : JSON.stringify(r.body),
    signal: r.signal,
    credentials: "same-origin",
  })
}

async function toError(res: Response): Promise<ApiError> {
  // Not every failure comes from the admin API (e.g. a proxy error page),
  // so the body may be missing or not JSON.
  const body = (await res.json().catch(() => null)) as ErrorBody | null
  return new ApiError(
    res.status,
    body?.error?.code ?? "http_error",
    body?.error?.message ?? res.statusText
  )
}

/** Outcome of a refresh attempt. */
type Refresh =
  /** New cookies are in the browser: retry the request. */
  | "ok"
  /** The login is over: the user must sign in again. */
  | "expired"

/**
 * The refresh in flight, shared by every request in this tab that hit 401
 * meanwhile: the server rotates the refresh token on each use, so
 * parallel refreshes would race each other.
 *
 * Other tabs share the cookies but not this promise, so two tabs can
 * still refresh at once. The server answers the loser with 409
 * `refresh_conflict`: the winner's new cookies are already in the
 * browser, so the loser retries too.
 */
let refreshing: Promise<Refresh> | null = null

function refreshSession(): Promise<Refresh> {
  refreshing ??= send("/session/refresh", { method: "POST" })
    .then(async (res): Promise<Refresh> => {
      if (res.ok) return "ok"
      const err = await toError(res)
      return err.code === "refresh_conflict" ? "ok" : "expired"
    })
    // A network error is not proof the login is over, but nothing can be
    // retried either; the original 401 surfaces and the user signs in.
    .catch((): Refresh => "expired")
    .finally(() => {
      refreshing = null
    })
  return refreshing
}

/**
 * Sends a request and returns its JSON answer (`undefined` for 204).
 * Only 401 `unauthorized` (an expired access token) refreshes the
 * session; any other error, wrong credentials at sign-in included, is
 * thrown as an {@link ApiError}.
 */
export async function api<T>(path: string, r: Request = {}): Promise<T> {
  let res = await send(path, r)
  if (res.status === 401) {
    const err = await toError(res)
    if (err.code !== "unauthorized") throw err
    if ((await refreshSession()) === "expired") throw err
    // At most one retry: a second 401 means the new cookies did not help.
    res = await send(path, r)
  }
  if (!res.ok) throw await toError(res)
  if (res.status === 204) return undefined as T
  return (await res.json()) as T
}
