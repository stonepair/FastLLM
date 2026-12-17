import { type ReactNode, useState } from "react"
import { type UseQueryResult, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import {
  Check,
  CircleCheck,
  KeyRound,
  Layers,
  type LucideIcon,
  Send,
  Server,
  TriangleAlert,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { useCanWrite } from "@/app/can"
import { usersQuery } from "@/api/accounts"
import { upstreamsQuery } from "@/api/upstreams"
import { groupsQuery } from "@/api/groups"
import { dailyUsageQuery, pricesQuery } from "@/api/prices"
import { firstClientRequestQuery } from "@/api/logs"
import { apiKeysQuery } from "@/api/api-keys"
import type { ApiKey, Upstream, Group, User } from "@/api/types"
import { PageHeader } from "@/components/page-header"
import { QueryError } from "@/components/query-error"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import {
  Item,
  ItemContent,
  ItemDescription,
  ItemGroup,
  ItemMedia,
  ItemTitle,
} from "@/components/ui/item"
import { Skeleton } from "@/components/ui/skeleton"
import { ConnectExamples, ConnectSheet } from "@/components/connect"
import { REPORT_DAYS, UsageOverview } from "@/components/usage-overview"
import { cn } from "@/lib/utils"
import { statusOf } from "@/routes/api-keys/api-key-status"
import { offeredModels } from "@/routes/groups/group-models"
import { PriceDialog } from "@/routes/prices/price-dialog"
import { unorderedIn } from "@/routes/upstreams/order"

/** API keys expiring within this many days are flagged. */
const EXPIRY_WARNING_DAYS = 7

/** The console overview and the guide to a first client request. */
export function DashboardPage() {
  const { t } = useTranslation()
  const upstreams = useQuery(upstreamsQuery)
  const apiKeys = useQuery(apiKeysQuery)
  const groups = useQuery(groupsQuery)
  const users = useQuery(usersQuery)
  const usage = useQuery(dailyUsageQuery(REPORT_DAYS))

  const error = upstreams.error ?? apiKeys.error ?? groups.error
  const enabledUpstreams = (upstreams.data ?? []).filter(
    (upstream) => upstream.enabled && upstream.key && upstream.models.length > 0
  )
  const routingGroups = groups.data ?? []
  const hasGroup = offeredModels(routingGroups, enabledUpstreams).length > 0
  const activeGroups = new Set(
    (apiKeys.data ?? [])
      .filter((key) => statusOf(key, apiKeys.dataUpdatedAt) === "active")
      .flatMap((key) => key.groups)
  )
  const models = offeredModels(
    routingGroups.filter((group) => activeGroups.has(group.id)),
    enabledUpstreams
  )
  const configured = models.length > 0
  const firstRequest = useQuery({
    ...firstClientRequestQuery,
    enabled: configured,
  })
  const showOverview = Boolean(upstreams.data?.length && apiKeys.data?.length)

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-6 **:data-[slot=card]:[--card-spacing:--spacing(6)]">
      <PageHeader
        title={t("nav.dashboard")}
        description={t("dashboard.description")}
        actions={
          configured &&
          firstRequest.data === true && <ConnectSheet model={models[0]} />
        }
      />
      {error ? (
        <QueryError
          error={error}
          retry={() => {
            void upstreams.refetch()
            void apiKeys.refetch()
            void groups.refetch()
          }}
        />
      ) : upstreams.isPending || apiKeys.isPending || groups.isPending ? (
        <>
          <Skeleton className="h-80 w-full" />
          <Skeleton className="h-52 w-full" />
        </>
      ) : (
        <>
          {(!configured ||
            firstRequest.data === false ||
            firstRequest.isError) && (
            <GettingStarted
              hasUpstream={enabledUpstreams.length > 0}
              hasGroup={hasGroup}
              hasApiKey={configured}
              request={
                configured && (
                  <FirstRequestStep models={models} check={firstRequest} />
                )
              }
            />
          )}
          {showOverview && (
            <>
              {usage.error ? (
                <QueryError error={usage.error} retry={usage.refetch} />
              ) : (
                <UsageOverview report={usage.data} loading={usage.isPending} />
              )}
              <div className="grid gap-6 @4xl/main:grid-cols-2">
                <UpstreamHealth
                  upstreams={upstreams.data ?? []}
                  now={upstreams.dataUpdatedAt}
                />
                <Attention
                  apiKeys={apiKeys.data ?? []}
                  users={users.data ?? []}
                  upstreams={upstreams.data ?? []}
                  groups={groups.data ?? []}
                  now={apiKeys.dataUpdatedAt}
                />
              </div>
            </>
          )}
        </>
      )}
    </div>
  )
}

/** Keys serving, cooling down, or upstreams tripped. */
function UpstreamHealth({
  upstreams,
  now,
}: {
  upstreams: Upstream[]
  /** When the list was fetched: cooldowns are compared with it. */
  now: number
}) {
  const { t } = useTranslation()
  let serving = 0
  let tripped = 0
  let keys = 0
  let cooling = 0
  for (const c of upstreams) {
    if (c.runtime.serving) serving++
    if (c.runtime.tripped) tripped++
    if (!c.enabled || !c.key) continue
    keys++
    const until = c.runtime.cooling_until
    if (until !== null && until > now) cooling++
  }
  const rows = [
    {
      label: t("dashboard.health.upstreams"),
      value: `${serving} / ${upstreams.length}`,
      bad: serving < upstreams.length,
    },
    {
      label: t("dashboard.health.keys"),
      value: `${keys - cooling} / ${keys}`,
      bad: cooling > 0,
    },
    {
      label: t("dashboard.health.tripped"),
      value: String(tripped),
      bad: tripped > 0,
    },
  ]
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t("dashboard.health.title")}</CardTitle>
        <CardDescription>{t("dashboard.health.hint")}</CardDescription>
        <CardAction>
          <Button variant="ghost" size="sm" asChild>
            <Link to="/upstreams">{t("dashboard.viewAll")}</Link>
          </Button>
        </CardAction>
      </CardHeader>
      <CardContent>
        <dl className="grid grid-cols-3 divide-x">
          {rows.map((r) => (
            <div key={r.label} className="flex flex-col gap-1 px-4 first:pl-0">
              <dt className="text-xs text-muted-foreground">{r.label}</dt>
              <dd
                className={
                  r.bad
                    ? "text-xl font-semibold text-warning tabular-nums"
                    : "text-xl font-semibold tabular-nums"
                }
              >
                {r.value}
              </dd>
            </div>
          ))}
        </dl>
      </CardContent>
    </Card>
  )
}

type Issue = {
  key: string
  title: string
  detail: string
  to: string
  /** Query string for `to`, e.g. which part of a page to open. */
  search?: Record<string, string>
}

/** What will stop requests soon, or needs a look: API keys, accounts,
 * upstreams, and upstreams left out of a model's own order. */
function Attention({
  apiKeys,
  users,
  upstreams,
  groups,
  now,
}: {
  apiKeys: ApiKey[]
  users: User[]
  upstreams: Upstream[]
  groups: Group[]
  now: number
}) {
  const { t } = useTranslation()
  const issues: Issue[] = []
  const soon = now + EXPIRY_WARNING_DAYS * 86_400_000
  for (const tk of apiKeys) {
    const s = statusOf(tk, now)
    if (s === "expired" || s === "limited" || s === "noUpstreams") {
      issues.push({
        key: `t${tk.id}`,
        title: tk.name,
        detail: t(`dashboard.issue.apiKey.${s}`),
        to: `/api-keys/${tk.sid}`,
      })
    } else if (
      s === "active" &&
      tk.expires_at !== null &&
      tk.expires_at * 1000 <= soon
    ) {
      issues.push({
        key: `t${tk.id}`,
        title: tk.name,
        detail: t("dashboard.issue.apiKey.expiring"),
        to: `/api-keys/${tk.sid}`,
      })
    }
  }
  for (const u of users) {
    if (u.enabled && u.billing === "prepaid" && u.balance <= 0) {
      issues.push({
        key: `u${u.id}`,
        title: u.name,
        detail: t("dashboard.issue.account.noBalance"),
        to: `/users/${u.sid}`,
      })
    }
  }
  for (const c of upstreams) {
    if (c.enabled && !c.runtime.serving) {
      issues.push({
        key: `c${c.id}`,
        title: c.name,
        detail: t("dashboard.issue.upstream.noKeys"),
        to: `/upstreams/${c.sid}`,
      })
    }
  }
  for (const g of groups) {
    for (const u of unorderedIn(upstreams, g)) {
      issues.push({
        key: `g${g.id}-${u.model}`,
        title: `${g.name} · ${u.model}`,
        detail: t("dashboard.issue.group.unordered", {
          count: u.upstreams.length,
        }),
        to: `/groups/${g.sid}`,
        search: { model: u.model },
      })
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>{t("dashboard.attention.title")}</CardTitle>
        <CardDescription>{t("dashboard.attention.hint")}</CardDescription>
      </CardHeader>
      <CardContent>
        {issues.length === 0 ? (
          <div className="flex items-center gap-2 text-sm text-muted-foreground">
            <CircleCheck className="size-4 text-success" aria-hidden />
            {t("dashboard.attention.none")}
          </div>
        ) : (
          <ItemGroup className="max-h-56 overflow-y-auto">
            {issues.slice(0, 20).map((i) => (
              <Item key={i.key} size="sm" asChild>
                <Link to={i.to} search={i.search}>
                  <ItemMedia>
                    <TriangleAlert className="text-warning" aria-hidden />
                  </ItemMedia>
                  <ItemContent>
                    <ItemTitle>{i.title}</ItemTitle>
                    <ItemDescription>{i.detail}</ItemDescription>
                  </ItemContent>
                </Link>
              </Item>
            ))}
          </ItemGroup>
        )}
      </CardContent>
    </Card>
  )
}

/** Pick a priced, reachable model for the example or price one in place. */
function FirstRequestStep({
  models,
  check,
}: {
  models: string[]
  check: UseQueryResult<boolean>
}) {
  const { t } = useTranslation()
  const canPrice = useCanWrite("prices")
  const prices = useQuery(pricesQuery)
  const [priceModel, setPriceModel] = useState<string | null>(null)
  const [checked, setChecked] = useState(false)

  if (prices.isPending) return <Skeleton className="h-20 w-full" />
  if (prices.isError && !prices.data)
    return <QueryError error={prices.error} retry={prices.refetch} />

  const priced = new Set((prices.data ?? []).map((row) => row.model))
  const model = models.find((name) => priced.has(name))
  return (
    <div className="flex flex-col gap-3">
      {model === undefined ? (
        <Alert>
          <TriangleAlert />
          <AlertTitle>
            {t("dashboard.start.request.missingPrice", { model: models[0] })}
          </AlertTitle>
          <AlertDescription>
            <p>{t("dashboard.start.request.priceRequired")}</p>
            {canPrice && (
              <Button
                size="sm"
                variant="outline"
                onClick={() => setPriceModel(models[0])}
              >
                {t("dashboard.start.request.setPrice")}
              </Button>
            )}
          </AlertDescription>
        </Alert>
      ) : (
        <>
          <ConnectExamples model={model} />
          {check.error ? (
            <QueryError error={check.error} retry={check.refetch} />
          ) : (
            <div className="flex flex-wrap items-center gap-3">
              <Button
                variant="outline"
                size="sm"
                disabled={check.isFetching}
                onClick={async () => {
                  const result = await check.refetch()
                  if (result.data)
                    toast.success(t("dashboard.start.request.success"))
                  setChecked(true)
                }}
              >
                {t("dashboard.start.request.check")}
              </Button>
              {checked && check.data === false && (
                <span role="status" className="text-sm text-muted-foreground">
                  {t("dashboard.start.request.waiting")}
                </span>
              )}
            </div>
          )}
        </>
      )}
      {priceModel && (
        <PriceDialog
          model={priceModel}
          lockModel
          taken={priced}
          onClose={() => setPriceModel(null)}
        />
      )}
    </div>
  )
}

/** One step of getting started. */
type Step = {
  key: "upstream" | "group" | "apiKey" | "request"
  icon: LucideIcon
  done: boolean
  /** The primary action and, if any, a secondary one. */
  action?: {
    to: "/upstreams/new" | "/groups/new" | "/api-keys/new"
    can: boolean
  }
  secondary?: { to: string }
}

/**
 * The steps to a first request, a card each down a dashed rail: done
 * ones ticked and quiet, the next one outlined in the accent with its
 * action filled in, the rest waiting.
 */
function GettingStarted({
  hasUpstream,
  hasGroup,
  hasApiKey,
  request,
}: {
  hasUpstream: boolean
  hasGroup: boolean
  hasApiKey: boolean
  request: ReactNode
}) {
  const { t } = useTranslation()
  const [expanded, setExpanded] = useState(true)
  const canUpstreams = useCanWrite("upstreams")
  const canApiKeys = useCanWrite("api_keys")
  const steps: Step[] = [
    {
      key: "upstream",
      icon: Server,
      done: hasUpstream,
      action: { to: "/upstreams/new", can: canUpstreams },
      secondary: { to: "/upstreams" },
    },
    {
      key: "group",
      icon: Layers,
      done: hasGroup,
      action: { to: "/groups/new", can: canUpstreams },
      secondary: { to: "/groups" },
    },
    {
      key: "apiKey",
      icon: KeyRound,
      done: hasApiKey,
      action: { to: "/api-keys/new", can: canApiKeys },
      secondary: { to: "/api-keys" },
    },
    { key: "request", icon: Send, done: false },
  ]
  const next = steps.findIndex((s) => !s.done)
  const done = steps.filter((s) => s.done).length

  return (
    <section className="flex flex-col gap-6">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h2 className="text-lg font-semibold tracking-tight">
            {t("dashboard.start.title")}
          </h2>
          <p className="text-sm text-muted-foreground">
            {t("dashboard.start.hint")}
          </p>
        </div>
        <div className="flex items-center gap-2">
          <Badge variant="secondary" className="tabular-nums">
            {t("dashboard.start.progress", { done, total: steps.length })}
          </Badge>
          <Button
            variant="ghost"
            size="sm"
            aria-expanded={expanded}
            onClick={() => setExpanded(!expanded)}
          >
            {t(
              expanded ? "dashboard.start.collapse" : "dashboard.start.expand"
            )}
          </Button>
        </div>
      </div>
      {expanded && (
        <ol className="flex flex-col [--step-inset:--spacing(4)] sm:[--step-inset:--spacing(6)]">
          {steps.map((s, i) => (
            <li key={s.key} className="flex flex-col">
              {i > 0 && (
                <span
                  aria-hidden
                  className="ml-[calc(var(--step-inset)+0.875rem+0.5px)] h-6 border-l border-dashed border-border"
                />
              )}
              <StepCard step={s} n={i + 1} current={i === next}>
                {s.key === "request" && request}
              </StepCard>
            </li>
          ))}
        </ol>
      )}
    </section>
  )
}

function StepCard({
  step: s,
  n,
  current,
  children,
}: {
  step: Step
  n: number
  /** The first step not done: outlined, its action the primary one. */
  current: boolean
  children: ReactNode
}) {
  const { t } = useTranslation()
  const k = `dashboard.start.${s.key}` as const
  return (
    <Card
      className={cn(
        "gap-4 px-(--step-inset) transition-colors",
        current && "border-primary/40 ring-1 ring-primary/40",
        s.done && "bg-card/60"
      )}
    >
      <div className="flex items-start gap-3">
        <span
          aria-hidden
          className={cn(
            "flex size-7 shrink-0 items-center justify-center rounded-full text-sm font-semibold tabular-nums",
            s.done
              ? "tone-success ring-1 ring-inset"
              : current
                ? "bg-primary text-primary-foreground"
                : "bg-foreground/85 text-background"
          )}
        >
          {s.done ? <Check className="size-4" /> : n}
        </span>
        <div className="flex min-w-0 flex-1 flex-col gap-1.5">
          <h3
            className={cn(
              "text-lg leading-7 font-semibold tracking-tight",
              s.done && "text-muted-foreground"
            )}
          >
            {t(`${k}.title`)}
            {s.done && (
              <span className="sr-only">
                {" "}
                · {t("dashboard.start.doneLabel")}
              </span>
            )}
          </h3>
          {!s.done && (
            <p className="text-sm text-muted-foreground">{t(`${k}.hint`)}</p>
          )}
        </div>
      </div>
      {s.key === "request"
        ? children && <div className="pl-10">{children}</div>
        : !s.done &&
          (s.action?.can || s.secondary) && (
            <div className="flex flex-wrap gap-2 pl-10">
              {s.action?.can && (
                <Button variant={current ? "default" : "outline"} asChild>
                  <Link to={s.action.to} search={{ setup: "1" }}>
                    <s.icon data-icon="inline-start" />
                    {t(`${k}.action` as "dashboard.start.upstream.action")}
                  </Link>
                </Button>
              )}
              {s.secondary && (
                <Button variant="outline" asChild>
                  <Link to={s.secondary.to}>
                    {t(`${k}.view` as "dashboard.start.upstream.view")}
                  </Link>
                </Button>
              )}
            </div>
          )}
    </Card>
  )
}
