import { useEffect, useMemo, useState } from "react"
import {
  keepPreviousData,
  useInfiniteQuery,
  useQuery,
} from "@tanstack/react-query"
import { Activity, RotateCw, Search, X } from "lucide-react"
import { useTranslation } from "react-i18next"

import { accountMembersQuery, usersQuery } from "@/api/accounts"
import { groupsQuery } from "@/api/groups"
import { upstreamsQuery } from "@/api/upstreams"
import {
  type LogFilters,
  logAccountsQuery,
  logFacetsQuery,
  requestLogsQuery,
} from "@/api/logs"
import { portalApiKeysQuery } from "@/api/portal"
import { infoQuery, meQuery } from "@/api/session"
import { apiKeysQuery } from "@/api/api-keys"
import { usePortalCan } from "@/app/can"
import { AccountKindIcon } from "@/components/account-kind"
import { PageHeader } from "@/components/page-header"
import {
  FilterButton,
  FilterPanel,
  FilterRoot,
  type FilterSection,
  useFilterPanel,
} from "@/components/filter-panel"
import { SearchFilter } from "@/components/search-filter"
import { VendorIcon } from "@/components/vendor-icon"
import { vendorOfModel } from "@/lib/vendors"
import { TimeRangePicker } from "@/components/time-range-picker"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Table,
  TableBody,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import {
  bounds,
  DEFAULT_RANGE,
  sameRange,
  type TimeRange,
} from "@/lib/time-range"
import { cn } from "@/lib/utils"
import { showFrom } from "@/components/responsive"
import type { LogSearch } from "@/components/detail-page"
import { LogRow, statusName } from "@/components/log-row"

type Where = "platform" | "portal"

/** How far back to look. */

const ALL = "_all"
/** How often live mode refetches. */
const LIVE_REFRESH_MS = 5_000

/**
 * The request log: what the relay served, newest first. The platform
 * sees every request; in the portal, a member sees their own, and
 * owners, admins and viewers the account's (the server decides, whatever
 * the filters ask).
 */
export function RequestLogsPage({
  where,
  scope = {},
  onClearScope,
  request,
  range: rangeProp,
  onRange,
}: {
  where: Where
  /** Only one API key's, upstream's or account's requests (`?api_key=`,
   * `?upstream=`, `?account=`), from its page. */
  scope?: LogSearch
  onClearScope?: (key: keyof LogSearch) => void
  /** A request to look up at once (`?request=`), e.g. from search. */
  request?: string
  /** The time range (`?range=`); the past 24 hours when absent. */
  range?: TimeRange
  onRange?: (r: TimeRange) => void
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const me = useQuery(meQuery)
  const portal = where === "portal"
  const seesAccount = usePortalCan("seeAllApiKeys")
  const seesMembers = usePortalCan("seeMembers")
  // From the URL when the route keeps it; else held here.
  const [localRange, setLocalRange] = useState<TimeRange>(DEFAULT_RANGE)
  const range = rangeProp ?? localRange
  const setRange = onRange ?? setLocalRange
  // Any of these models, statuses and accounts; empty for all.
  const [models, setModels] = useState<Set<string>>(new Set())
  const [statuses, setStatuses] = useState<Set<string>>(new Set())
  const [accounts, setAccounts] = useState<Set<string>>(new Set())
  // A member, in the portal: one account's people are few.
  const [who, setWho] = useState(ALL)
  const [filtersOpen, setFiltersOpen] = useFilterPanel("logs", "hidden")
  // Looking up one request by its id: the other filters do not apply.
  const [requestId, setRequestId] = useState(request ?? "")
  const lookingUp = requestId.trim() !== ""

  // What the filters can pick from.
  const users = useQuery({ ...usersQuery, enabled: !portal })
  const upstreams = useQuery({ ...upstreamsQuery, enabled: !portal })
  const groups = useQuery({
    ...groupsQuery,
    enabled: !portal && scope.group !== undefined,
  })
  // Key names for the "user" column; a deleted key shows as its id.
  const platformApiKeys = useQuery({ ...apiKeysQuery, enabled: !portal })
  const portalApiKeys = useQuery({
    ...portalApiKeysQuery,
    enabled: portal && seesAccount,
  })
  const members = useQuery({
    ...accountMembersQuery({ kind: "portal" }),
    enabled: portal && seesAccount && seesMembers,
  })

  // "Now" for the range, captured when it is picked (or refreshed), so
  // the pages of one view line up. Live moves it every few seconds.
  const [now, setNow] = useState(() => Date.now())
  const pickRange = (r: TimeRange) => {
    setRange(r)
    setNow(Date.now())
  }
  useEffect(() => {
    if (range.kind !== "live") return
    const id = window.setInterval(() => setNow(Date.now()), LIVE_REFRESH_MS)
    return () => window.clearInterval(id)
  }, [range.kind])
  const { since, until } = bounds(range, now)
  const info = useQuery({ ...infoQuery, enabled: !portal })

  const filters: LogFilters = lookingUp
    ? { request_id: requestId.trim() }
    : {
        since,
        until,
      }
  if (!lookingUp) {
    if (scope.api_key !== undefined) filters.api_key = scope.api_key
    if (scope.upstream !== undefined) filters.upstream = scope.upstream
    if (!portal && scope.group !== undefined) filters.group = scope.group
    if (scope.account !== undefined) filters.account = scope.account
    if (accounts.size > 0) filters.account = [...accounts].map(Number)
    if (who !== ALL) filters.member = Number(who)
  }
  // What the model and status chips can offer: counted for the range and
  // scope, before those two filters, which apply after.
  const facets = useQuery({
    ...logFacetsQuery(where, filters),
    enabled: !lookingUp,
  })
  if (!lookingUp) {
    if (models.size > 0) filters.model = [...models]
    if (statuses.size > 0) filters.status = [...statuses].map(Number)
  }

  // Keep the last rows on screen while the new query runs, so changing
  // a filter or refreshing updates the table in place instead of
  // blanking it to a skeleton. See `frozen` below.
  const logs = useInfiniteQuery({
    ...requestLogsQuery(where, filters),
    placeholderData: keepPreviousData,
  })
  const rows = useMemo(() => logs.data?.pages.flat() ?? [], [logs.data])
  const page = usePages(rows, "logs-request-logs", {
    more: logs.hasNextPage,
    loading: logs.isFetchingNextPage,
    load: logs.fetchNextPage,
  })
  // A query that replaces the rows freezes the table: the old rows stay
  // visible, dimmed and unclickable, until the answer arrives. Loading
  // the next page appends below the rows already shown, so it is not a
  // replacement and leaves the table alone.
  const refreshing = logs.isFetching && !logs.isFetchingNextPage
  const frozen = cn(
    "transition-opacity duration-150",
    refreshing && "pointer-events-none opacity-60"
  )

  // Where the serving upstream sat for this request's API key: among the
  // enabled upstreams serving the model in the key's groups, each at its
  // best place in them, the rank of its priority (0 the main level, the
  // rest fallbacks in the order a retry reaches them). From today's
  // upstreams and groups, not the request's.
  const keyGroups = useMemo(
    () => new Map((platformApiKeys.data ?? []).map((k) => [k.id, k.groups])),
    [platformApiKeys.data]
  )
  const tierOf = useMemo(() => {
    const enabled = (upstreams.data ?? []).filter((c) => c.enabled)
    return (
      model: string,
      upstreamId: number | null,
      apiKeyId: number | null
    ): number | undefined => {
      const groups = apiKeyId === null ? undefined : keyGroups.get(apiKeyId)
      if (upstreamId === null || !groups) return undefined
      const best = new Map<number, number>()
      for (const c of enabled) {
        if (!c.models.some((m) => m.model === model)) continue
        const ps = c.groups
          .filter((g) => groups.includes(g.id))
          .map((g) => g.priority)
        if (ps.length) best.set(c.id, Math.max(...ps))
      }
      if (!best.has(upstreamId)) return undefined
      const levels = [...new Set(best.values())].sort((a, b) => b - a)
      return levels.indexOf(best.get(upstreamId)!)
    }
  }, [upstreams.data, keyGroups])

  const names = useMemo(() => {
    const account = new Map((users.data ?? []).map((u) => [u.id, u.name]))
    const member = new Map(
      (members.data ?? []).map((m) => [m.id, m.display_name ?? m.username])
    )
    const apiKey = new Map(
      ((portal ? portalApiKeys.data : platformApiKeys.data) ?? []).map((k) => [
        k.id,
        k.name,
      ])
    )
    return { account, member, apiKey }
  }, [
    users.data,
    members.data,
    portal,
    portalApiKeys.data,
    platformApiKeys.data,
  ])
  // The panel: status codes and models. Each counts the requests the
  // other leaves, so a chip says what picking it would show.
  const sections = useMemo((): FilterSection[] => {
    const byStatus = new Map<string, number>()
    const byModel = new Map<string, number>()
    for (const f of facets.data ?? []) {
      const status = String(f.status)
      if (models.size === 0 || models.has(f.model))
        byStatus.set(status, (byStatus.get(status) ?? 0) + f.count)
      if (statuses.size === 0 || statuses.has(status))
        byModel.set(f.model, (byModel.get(f.model) ?? 0) + f.count)
    }
    // Chosen values stay offered, so a choice can be undone.
    for (const v of statuses) if (!byStatus.has(v)) byStatus.set(v, 0)
    for (const v of models) if (!byModel.has(v)) byModel.set(v, 0)
    return [
      {
        key: "status",
        title: t("logs.filter.status"),
        options: [...byStatus]
          .sort(([a], [b]) => Number(a) - Number(b))
          .map(([v, count]) => ({
            value: v,
            label: v,
            hint: statusName(Number(v), t),
            icon: <StatusDot status={Number(v)} />,
            count,
          })),
        selected: statuses,
        onChange: setStatuses,
        fold: false,
      },
      {
        key: "model",
        title: t("logs.filter.model"),
        options: [...byModel]
          .sort(([a, x], [b, y]) => y - x || a.localeCompare(b))
          .map(([v, count]) => ({
            value: v,
            label: v || t("logs.noModel"),
            icon: v ? (
              <VendorIcon name={v} vendor={vendorOfModel(v)} size="sm" />
            ) : undefined,
            count,
          })),
        selected: models,
        onChange: setModels,
      },
    ]
  }, [facets.data, models, statuses, t])
  // What the page was opened for, as removable chips.
  const scoped: { key: keyof LogSearch; label: string }[] = []
  if (scope.api_key !== undefined)
    scoped.push({
      key: "api_key",
      label: t("logs.forApiKey", {
        name: names.apiKey.get(scope.api_key) ?? `#${scope.api_key}`,
      }),
    })
  if (scope.upstream !== undefined)
    scoped.push({
      key: "upstream",
      label: t("logs.forUpstream", {
        name:
          upstreams.data?.find((c) => c.id === scope.upstream)?.name ??
          `#${scope.upstream}`,
      }),
    })
  if (scope.group !== undefined)
    scoped.push({
      key: "group",
      label: t("routing.forGroup", {
        name:
          groups.data?.find((g) => g.id === scope.group)?.name ??
          `#${scope.group}`,
      }),
    })
  if (scope.account !== undefined)
    scoped.push({
      key: "account",
      label: t("logs.forAccount", {
        name: names.account.get(scope.account) ?? `#${scope.account}`,
      }),
    })
  const filtered =
    lookingUp ||
    scoped.length > 0 ||
    !sameRange(range, DEFAULT_RANGE) ||
    models.size > 0 ||
    statuses.size > 0 ||
    accounts.size > 0 ||
    who !== ALL

  const description = !portal
    ? t("logs.description")
    : seesAccount
      ? t("logs.descriptionAccount")
      : t("logs.descriptionMine")

  // In the portal, those who see more than themselves pick a member.
  const whoOptions: { value: string; label: string }[] =
    portal && seesAccount
      ? (members.data ?? []).map((m) => ({
          value: String(m.id),
          label: m.display_name ?? m.username,
        }))
      : []

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t(portal ? "nav.portalLogs" : "nav.logs")}
        description={description}
      />
      <FilterRoot
        open={filtersOpen}
        onOpenChange={setFiltersOpen}
        className="flex flex-col gap-3"
      >
        <div className="flex flex-wrap items-center gap-2">
          {!lookingUp && (
            <TimeRangePicker
              value={range}
              onChange={pickRange}
              now={now}
              retentionDays={info.data?.log_retention_days}
            />
          )}
          <div className="relative w-full sm:w-64">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              className="h-8 pl-8 font-mono text-xs"
              placeholder={t("logs.requestIdPlaceholder")}
              aria-label={t("logs.requestId")}
              value={requestId}
              onChange={(e) => setRequestId(e.target.value)}
            />
          </div>
          {scoped.map(({ key, label }) => (
            <Badge
              key={key}
              variant="secondary"
              className="h-8 gap-1 pr-1 pl-2.5"
            >
              {label}
              {onClearScope && (
                <Button
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t("logs.clearScope")}
                  onClick={() => onClearScope(key)}
                >
                  <X />
                </Button>
              )}
            </Badge>
          ))}
          {!portal && !lookingUp && (
            <SearchFilter
              title={t("logs.filter.account")}
              query={(name) => logAccountsQuery({ since, until, name })}
              toHit={(a) => a}
              selected={accounts}
              onChange={setAccounts}
              nameOf={(id) => names.account.get(Number(id))}
              icon={(a) => <AccountKindIcon kind={a.kind ?? ""} />}
            />
          )}
          {whoOptions.length > 0 && !lookingUp && (
            <Select value={who} onValueChange={setWho}>
              <SelectTrigger className="w-44" aria-label={t("logs.who")}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  <SelectItem value={ALL}>{t("logs.everyone")}</SelectItem>
                  {whoOptions.map((o) => (
                    <SelectItem key={o.value} value={o.value}>
                      {o.label}
                    </SelectItem>
                  ))}
                </SelectGroup>
              </SelectContent>
            </Select>
          )}
          {filtered && (
            <Button
              variant="ghost"
              onClick={() => {
                pickRange(DEFAULT_RANGE)
                setModels(new Set())
                setStatuses(new Set())
                setAccounts(new Set())
                setWho(ALL)
                setRequestId("")
              }}
            >
              <X data-icon="inline-start" />
              {t("upstreams.filter.clearAll")}
            </Button>
          )}
          {!lookingUp && <FilterButton sections={sections} />}
          <Button
            variant="outline"
            onClick={() => {
              setNow(Date.now())
              void logs.refetch()
            }}
            disabled={logs.isFetching}
          >
            <RotateCw
              data-icon="inline-start"
              className={cn(logs.isFetching && "animate-spin")}
            />
            {t("logs.refresh")}
          </Button>
        </div>
        {!lookingUp && <FilterPanel sections={sections} />}
      </FilterRoot>
      {logs.error ? (
        <QueryError error={logs.error} retry={logs.refetch} />
      ) : logs.isPending ? (
        <Skeleton className="h-64 w-full" />
      ) : rows.length === 0 ? (
        <Empty
          className={cn("border", frozen)}
          aria-busy={refreshing || undefined}
        >
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <Activity />
            </EmptyMedia>
            <EmptyTitle>{t("logs.emptyTitle")}</EmptyTitle>
            <EmptyDescription>
              {t(filtered ? "logs.emptyFiltered" : "logs.emptyDescription")}
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <div className="flex flex-col gap-3">
          <div
            className={cn("rounded-md border bg-card", frozen)}
            aria-busy={refreshing || undefined}
          >
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className={cn("w-0", showFrom("md"))}>
                    <span className="sr-only">
                      {t("upstreams.filter.vendor")}
                    </span>
                  </TableHead>
                  <TableHead>{t("prices.col.model")}</TableHead>
                  <TableHead>{t("logs.col.status")}</TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("logs.col.client")}
                  </TableHead>
                  {(!portal || seesAccount) && (
                    <TableHead className={showFrom("lg")}>
                      {t("logs.col.who")}
                    </TableHead>
                  )}
                  {!portal && (
                    <TableHead className={showFrom("xl")}>
                      {t("logs.col.upstream")}
                    </TableHead>
                  )}
                  <TableHead className={showFrom("md")}>
                    {t("logs.col.tokens")}
                  </TableHead>
                  <TableHead className={showFrom("sm")}>
                    {t("logs.col.cost")}
                  </TableHead>
                  <TableHead>{t("logs.col.latency")}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {page.rows.map((r) => (
                  <LogRow
                    key={r.id}
                    log={r}
                    lang={lang}
                    who={
                      !portal
                        ? r.user_id === null
                          ? // Every request is billed but these: the
                            // gateway's own probe, and one refused before
                            // any API key was recognised.
                            r.origin === "probe"
                            ? t("logs.systemProbe")
                            : "—"
                          : (names.account.get(r.user_id) ?? `#${r.user_id}`)
                        : seesAccount
                          ? r.member_id === null
                            ? t("logs.byPlatform")
                            : (names.member.get(r.member_id) ??
                              (r.member_id === me.data?.member?.id
                                ? t("members.you")
                                : `#${r.member_id}`))
                          : undefined
                    }
                    keyName={
                      r.api_key_id === null
                        ? undefined
                        : (names.apiKey.get(r.api_key_id) ?? `#${r.api_key_id}`)
                    }
                    host={
                      portal || r.upstream_id === null
                        ? undefined
                        : hostOf(
                            (upstreams.data ?? []).find(
                              (c) => c.id === r.upstream_id
                            )?.base_url
                          )
                    }
                    tier={
                      portal
                        ? undefined
                        : tierOf(r.model, r.upstream_id, r.api_key_id)
                    }
                    upstream={
                      portal
                        ? undefined
                        : (r.upstream_name ??
                          (r.upstream_id === null
                            ? "—"
                            : ((upstreams.data ?? []).find(
                                (c) => c.id === r.upstream_id
                              )?.name ?? `#${r.upstream_id}`)))
                    }
                  />
                ))}
              </TableBody>
            </Table>
          </div>
          <Pager pages={page} />
        </div>
      )}
    </div>
  )
}

/** A status code's class at a glance: green for 2xx, yellow for 4xx,
 * red for 5xx; grey for anything else (a request that never got one). */
function StatusDot({ status }: { status: number }) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        "size-2 shrink-0 rounded-full",
        status >= 500
          ? "bg-destructive"
          : status >= 400
            ? "bg-warning"
            : status >= 200 && status < 300
              ? "bg-success"
              : "bg-muted-foreground/50"
      )}
    />
  )
}

/** api.openai.com from https://api.openai.com/v1. */
function hostOf(url: string | undefined): string | undefined {
  if (!url) return undefined
  try {
    return new URL(url).host
  } catch {
    return undefined
  }
}
