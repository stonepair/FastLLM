import { type ReactNode, useState } from "react"
import { type UseQueryResult, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import {
  Check,
  CircleHelp,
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
import type { User } from "@/api/types"
import { usersQuery } from "@/api/accounts"
import { upstreamsQuery } from "@/api/upstreams"
import { groupsQuery } from "@/api/groups"
import { dailyUsageQuery, pricesQuery } from "@/api/prices"
import { firstClientRequestQuery } from "@/api/logs"
import { apiKeysQuery } from "@/api/api-keys"
import { DashboardUsage } from "@/components/dashboard-usage"
import { PageHeader } from "@/components/page-header"
import { QueryError } from "@/components/query-error"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card } from "@/components/ui/card"
import { LoadingBlock } from "@/components/ui/empty"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { Activity, REPORT_DAYS } from "@/components/usage-overview"
import { usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { statusOf } from "@/routes/api-keys/api-key-status"
import { offeredModels } from "@/routes/groups/group-models"
import { PriceDialog } from "@/routes/prices/price-dialog"

const summaryPanel = "min-w-0 rounded-summary bg-muted/80 p-4 @2xl/main:p-5"

/** The console overview and the guide to a first client request. */
export function DashboardPage() {
  const { t } = useTranslation()
  const accounts = useQuery(usersQuery)
  const upstreams = useQuery(upstreamsQuery)
  const apiKeys = useQuery(apiKeysQuery)
  const groups = useQuery(groupsQuery)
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
  // Decide between onboarding and the overview before mounting the card grid.
  const loading =
    !error && (upstreams.isPending || apiKeys.isPending || groups.isPending)

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-6 **:data-[slot=card]:[--card-spacing:--spacing(6)]">
      <PageHeader
        title={t("nav.dashboard")}
        description={t("dashboard.description")}
      />
      {!loading && (
        <div className="flex min-w-0 flex-col gap-3 border-b pb-6">
          <AccountTotals accounts={accounts} />
          {showOverview &&
            (usage.error ? (
              <QueryError error={usage.error} retry={usage.refetch} />
            ) : (
              <section className={summaryPanel}>
                <h2 className="mb-3 text-sm font-medium">
                  {t("overview.activity")}
                </h2>
                <Activity report={usage.data} metric="requests" gridOnly />
              </section>
            ))}
        </div>
      )}
      {error ? (
        <QueryError
          error={error}
          retry={() => {
            void upstreams.refetch()
            void apiKeys.refetch()
            void groups.refetch()
          }}
        />
      ) : loading ? (
        <LoadingBlock className="min-h-80 w-full" />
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
          {showOverview && !usage.error && (
            <DashboardUsage
              today={usage.data?.today}
              keys={apiKeys.data ?? []}
            />
          )}
        </>
      )}
    </div>
  )
}

/** Platform-wide account totals stay independent of the usage filters. */
function AccountTotals({ accounts }: { accounts: UseQueryResult<User[]> }) {
  const { t, i18n } = useTranslation()
  const canTopUp = useCanWrite("accounts")
  if (accounts.error)
    return <QueryError error={accounts.error} retry={accounts.refetch} />

  let balance = 0
  let spent = 0
  for (const account of accounts.data ?? []) {
    // A postpaid debt cannot consume another account's credit.
    balance += Math.max(0, account.balance)
    spent += account.spent
  }
  return (
    <section className="grid gap-3 @2xl/main:grid-cols-2">
      {(
        [
          ["balance", balance, t("dashboard.balanceHint")],
          ["lifetimeSpend", spent, t("dashboard.spendHint")],
        ] as const
      ).map(([metric, amount, hint]) => (
        <div key={metric} className={summaryPanel}>
          <h2 className="flex items-center gap-1.5 text-sm font-normal">
            {t(`dashboard.${metric}`)}
            <Tooltip>
              <TooltipTrigger asChild>
                <button
                  type="button"
                  aria-label={hint}
                  className="rounded-full text-muted-foreground hover:text-foreground"
                >
                  <CircleHelp className="size-3.5" />
                </button>
              </TooltipTrigger>
              <TooltipContent>{hint}</TooltipContent>
            </Tooltip>
          </h2>
          <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
            <div className="min-w-0 text-2xl font-semibold tracking-tight wrap-anywhere tabular-nums @4xl/main:text-3xl">
              {accounts.data ? usd(amount, i18n.language) : "—"}{" "}
              <span className="text-sm font-normal tracking-normal text-muted-foreground">
                USD
              </span>
            </div>
            {metric === "balance" && canTopUp && (
              <Button
                asChild
                className="h-9 rounded-full bg-foreground px-4 text-background hover:bg-foreground/85"
              >
                <Link to="/users">{t("dashboard.topUp")}</Link>
              </Button>
            )}
          </div>
        </div>
      ))}
    </section>
  )
}

/** Check that a reachable model is priced before checking the first request. */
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

  if (prices.isPending) return <LoadingBlock className="h-20 w-full" />
  if (prices.isError && !prices.data)
    return <QueryError error={prices.error} retry={prices.refetch} />

  const priced = new Set((prices.data ?? []).map((row) => row.model))
  const hasPrice = models.some((name) => priced.has(name))
  return (
    <div className="flex flex-col gap-3">
      {!hasPrice ? (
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
      ) : check.error ? (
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
 * The steps to a first request, a card each down a dashed rail.
 * Completed steps show a check mark, and the next step uses a filled action.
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
  current: boolean
  children: ReactNode
}) {
  const { t } = useTranslation()
  const k = `dashboard.start.${s.key}` as const
  return (
    <Card
      className={cn(
        "gap-4 px-(--step-inset) transition-colors",
        current && "border-primary/15",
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
