import { useQuery } from "@tanstack/react-query"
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

import { useCanWrite } from "@/app/can"
import { usersQuery } from "@/api/accounts"
import { upstreamsQuery } from "@/api/upstreams"
import { groupsQuery } from "@/api/groups"
import { dailyUsageQuery } from "@/api/prices"
import { apiKeysQuery } from "@/api/api-keys"
import type { ApiKey, Upstream, Group, User } from "@/api/types"
import { PageHeader } from "@/components/page-header"
import { QueryError } from "@/components/query-error"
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
import { unorderedIn } from "@/routes/upstreams/order"

/** API keys expiring within this many days are flagged. */
const EXPIRY_WARNING_DAYS = 7

/**
 * `/`: the console's overview. A gateway with nothing set up yet gets
 * the steps to its first request; one in use gets its usage over the
 * last year, how its upstreams are doing and what needs a look.
 */
export function DashboardPage() {
  const { t } = useTranslation()
  const upstreams = useQuery(upstreamsQuery)
  const apiKeys = useQuery(apiKeysQuery)
  const groups = useQuery(groupsQuery)
  const users = useQuery(usersQuery)
  const usage = useQuery(dailyUsageQuery(REPORT_DAYS))

  const error = upstreams.error ?? apiKeys.error ?? groups.error ?? usage.error
  // A model an upstream serves, so the examples ask for something real.
  const model = upstreams.data
    ?.filter((c) => c.enabled)
    .flatMap((c) => c.models.map((m) => m.model))[0]
  const setUp =
    upstreams.data !== undefined &&
    apiKeys.data !== undefined &&
    upstreams.data.length > 0 &&
    apiKeys.data.length > 0

  return (
    // Roomier cards than the list pages': the overview is read, not
    // worked through.
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-6 **:data-[slot=card]:[--card-spacing:--spacing(6)]">
      <PageHeader
        title={t("nav.dashboard")}
        description={t("dashboard.description")}
        actions={setUp && <ConnectSheet model={model} />}
      />
      {error ? (
        <QueryError
          error={error}
          retry={() => {
            void upstreams.refetch()
            void apiKeys.refetch()
            void groups.refetch()
            void usage.refetch()
          }}
        />
      ) : upstreams.isPending || apiKeys.isPending ? (
        <div className="flex flex-col gap-4">
          <Skeleton className="h-80 w-full" />
          <Skeleton className="h-52 w-full" />
        </div>
      ) : !setUp ? (
        <GettingStarted
          upstreams={upstreams.data?.length ?? 0}
          groups={groups.data?.length ?? 0}
          apiKeys={apiKeys.data?.length ?? 0}
          model={model}
        />
      ) : (
        <>
          <UsageOverview report={usage.data} loading={usage.isPending} />
          <div className="grid gap-6 @4xl/main:grid-cols-2">
            <UpstreamHealth
              upstreams={upstreams.data}
              now={upstreams.dataUpdatedAt}
            />
            <Attention
              apiKeys={apiKeys.data}
              users={users.data ?? []}
              upstreams={upstreams.data}
              groups={groups.data ?? []}
              now={apiKeys.dataUpdatedAt}
            />
          </div>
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

/** One step of getting started. */
type Step = {
  key: "upstream" | "group" | "apiKey" | "request"
  icon: LucideIcon
  done: boolean
  /** The primary action and, if any, a secondary one. */
  action?: { to: string; can: boolean }
  secondary?: { to: string }
}

/**
 * The steps to a first request, a card each down a dashed rail: done
 * ones ticked and quiet, the next one outlined in the accent with its
 * action filled in, the rest waiting.
 */
function GettingStarted({
  upstreams,
  groups,
  apiKeys,
  model,
}: {
  upstreams: number
  groups: number
  apiKeys: number
  /** A model the gateway serves, for the example request. */
  model?: string
}) {
  const { t } = useTranslation()
  const canUpstreams = useCanWrite("upstreams")
  const canApiKeys = useCanWrite("api_keys")
  const steps: Step[] = [
    {
      key: "upstream",
      icon: Server,
      done: upstreams > 0,
      action: { to: "/upstreams/new", can: canUpstreams },
      secondary: { to: "/upstreams" },
    },
    {
      key: "group",
      icon: Layers,
      done: groups > 0,
      action: { to: "/groups/new", can: canUpstreams },
      secondary: { to: "/groups" },
    },
    {
      key: "apiKey",
      icon: KeyRound,
      done: apiKeys > 0,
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
        <Badge variant="secondary" className="tabular-nums">
          {t("dashboard.start.progress", { done, total: steps.length - 1 })}
        </Badge>
      </div>
      <ol className="flex flex-col">
        {steps.map((s, i) => (
          <li key={s.key} className="flex flex-col">
            {i > 0 && (
              <span
                aria-hidden
                className="ml-[2.375rem] h-6 border-l border-dashed border-border"
              />
            )}
            <StepCard step={s} n={i + 1} current={i === next} model={model} />
          </li>
        ))}
      </ol>
    </section>
  )
}

function StepCard({
  step: s,
  n,
  current,
  model,
}: {
  step: Step
  n: number
  /** The first step not done: outlined, its action the primary one. */
  current: boolean
  model?: string
}) {
  const { t } = useTranslation()
  const k = `dashboard.start.${s.key}` as const
  return (
    <Card
      className={cn(
        "gap-4 transition-colors",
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
          <p className="text-sm text-muted-foreground">{t(`${k}.hint`)}</p>
        </div>
      </div>
      {s.key === "request" ? (
        // Shown from the start, so the last step is not an empty box;
        // the guide goes once an API key exists.
        <div className="pl-10">
          <ConnectExamples model={model} />
        </div>
      ) : (
        !s.done &&
        (s.action?.can || s.secondary) && (
          <div className="flex flex-wrap gap-2 pl-10">
            {s.action?.can && (
              <Button variant={current ? "default" : "outline"} asChild>
                <Link to={s.action.to}>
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
        )
      )}
    </Card>
  )
}
