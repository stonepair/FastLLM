/**
 * Request logs, the audit log and spend reports, read-only:
 * `crates/server/src/admin/logs.rs` and `reports.rs`.
 */

import {
  infiniteQueryOptions,
  keepPreviousData,
  queryOptions,
} from "@tanstack/react-query"

import { api, href } from "./client"
import { keys } from "./keys"
import type {
  AuditActorView,
  AuditEntryView,
  AuditFacet,
  LogAccountView,
  LogFacet,
  RequestLog,
  SpendReport,
} from "./types"

/** Rows per page of a log. */
const PAGE = 50

/** A log read a page at a time, newest first; the next page starts
 * before the last row's id. */
export function pages<T extends { id: number }>(
  queryKey: readonly unknown[],
  path: string,
  filters: object,
  /** The customer account to read in, instead of this tab's. */
  account?: number
) {
  return infiniteQueryOptions({
    queryKey,
    queryFn: ({ pageParam, signal }) =>
      api<T[]>(path, {
        query: { ...filters, limit: PAGE, before: pageParam },
        signal,
        account,
      }),
    initialPageParam: undefined as number | undefined,
    getNextPageParam: (last) =>
      last.length === PAGE ? last[last.length - 1].id : undefined,
  })
}

export type Where = "platform" | "portal"

export type LogFilters = {
  /** Any of these; empty or missing for all. */
  model?: string[]
  status?: number[]
  outcome?: "failed" | "ok"
  account?: number | number[]
  team?: number
  member?: number
  api_key?: number
  upstream?: number
  group?: number
  /** Unix milliseconds, `[since, until)`. */
  since?: number
  until?: number
  /** One request, by the id in its `x-fastllm-request-id`. */
  request_id?: string
}

/** Request logs, on the platform or in the portal. */
export const requestLogsQuery = (where: Where, f: LogFilters) =>
  pages<RequestLog>(
    where === "portal" ? keys.portal.logs(f) : keys.logs(f),
    where === "portal" ? "/portal/logs" : "/logs",
    f
  )

/** The latest completed client requests that considered a channel in the group. */
export const recentGroupRoutesQuery = (group: number, since: number) =>
  queryOptions({
    queryKey: [...keys.logs({ group, since }), "recent-routes"],
    queryFn: ({ signal }) =>
      api<RequestLog[]>("/logs", {
        query: { group, since, origin: "client", limit: 12 },
        signal,
      }),
    refetchInterval: 10_000,
  })

/** Whether an actual client has completed a request through the gateway. */
export const firstClientRequestQuery = queryOptions({
  queryKey: [...keys.logs({}), "client-success"],
  queryFn: async ({ signal }) => {
    const rows = await api<RequestLog[]>("/logs", {
      query: { origin: "client", outcome: "ok", limit: 1 },
      signal,
    })
    return rows.length > 0
  },
})

/** What the request log's model and status filters can offer over a
 * range and scope: each model and status with its count. */
export const logFacetsQuery = (
  where: Where,
  f: Pick<
    LogFilters,
    "since" | "until" | "account" | "member" | "api_key" | "upstream" | "group"
  >
) =>
  queryOptions({
    queryKey:
      where === "portal"
        ? [...keys.portal.logs(f), "facets"]
        : keys.logFacets(f),
    queryFn: ({ signal }) =>
      api<LogFacet[]>(
        where === "portal" ? "/portal/logs/facets" : "/logs/facets",
        {
          query: f,
          signal,
        }
      ),
    placeholderData: keepPreviousData,
  })

/** How many accounts the request log's account filter asks for at a time. */
const LOG_ACCOUNTS_PAGE = 20

/** Customer accounts whose name contains `name`, the busiest in the range
 * first, a page at a time as the list scrolls. */
export const logAccountsQuery = (
  f: Pick<LogFilters, "since" | "until"> & { name?: string }
) =>
  infiniteQueryOptions({
    queryKey: keys.logAccounts(f),
    queryFn: ({ signal, pageParam }) =>
      api<LogAccountView[]>("/logs/accounts", {
        query: { ...f, offset: pageParam, limit: LOG_ACCOUNTS_PAGE },
        signal,
      }),
    initialPageParam: 0,
    getNextPageParam: (last, all) =>
      last.length < LOG_ACCOUNTS_PAGE
        ? undefined
        : all.length * LOG_ACCOUNTS_PAGE,
    placeholderData: keepPreviousData,
  })

export type AuditFilters = {
  /** Unix milliseconds, `[since, until)`. */
  since?: number
  until?: number
  /** Any of these; empty or missing for all. */
  type?: string[]
  action?: string[]
  source?: string[]
  member?: number[]
  q?: string
}

export const auditQuery = (f: AuditFilters) =>
  pages<AuditEntryView>(keys.audit(f), "/audit", f)

/** What the audit filters can offer over a time range and search: each
 * combination of type, action, source and member, with its count. */
export const auditFacetsQuery = (
  f: Pick<AuditFilters, "since" | "until" | "q" | "member">
) =>
  queryOptions({
    queryKey: keys.auditFacets(f),
    queryFn: ({ signal }) =>
      api<AuditFacet[]>("/audit/facets", { query: f, signal }),
    placeholderData: keepPreviousData,
  })

export type SpendParams = {
  month: string
  by: string
  tag?: string
  account?: number
  org?: number
}

const spendPath = (where: Where, org?: number) => {
  const prefix = where === "portal" ? "/portal" : ""
  return org === undefined
    ? `${prefix}/reports/spend`
    : `${prefix}/orgs/${org}/spend`
}

/** A month's spend report, on the platform or in the portal. */
export const spendReportQuery = (where: Where, p: SpendParams) =>
  queryOptions({
    queryKey: where === "portal" ? keys.portal.spend(p) : keys.spend(p),
    queryFn: ({ signal }) =>
      api<SpendReport>(spendPath(where, p.org), { query: p, signal }),
  })

/** Where the CSV of a report downloads from (same origin, cookies sent). */
export const spendCsvUrl = (where: Where, p: SpendParams) =>
  href(spendPath(where, p.org), { ...p, format: "csv" })

/** How many people the operator filter asks for at a time. */
const ACTORS_PAGE = 20

/** People with entries in the range whose name contains `name`, most
 * active first, a page at a time as the list scrolls. */
export const auditActorsQuery = (
  f: Pick<AuditFilters, "since" | "until"> & { name?: string }
) =>
  infiniteQueryOptions({
    queryKey: keys.auditActors(f),
    queryFn: ({ signal, pageParam }) =>
      api<AuditActorView[]>("/audit/actors", {
        query: { ...f, offset: pageParam, limit: ACTORS_PAGE },
        signal,
      }),
    initialPageParam: 0,
    getNextPageParam: (last, all) =>
      last.length < ACTORS_PAGE ? undefined : all.length * ACTORS_PAGE,
    placeholderData: keepPreviousData,
  })
