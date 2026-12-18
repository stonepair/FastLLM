import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { BarChart3, KeyRound } from "lucide-react"
import { useTranslation } from "react-i18next"

import { usePortalCan } from "@/app/can"
import { portalAccountQuery, portalDailyUsageQuery } from "@/api/portal"
import type { PortalAccount } from "@/api/types"
import { PageHeader } from "@/components/page-header"
import { AccountKindBadge } from "@/components/account-kind"
import { QueryError } from "@/components/query-error"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import { Separator } from "@/components/ui/separator"
import { Skeleton } from "@/components/ui/skeleton"
import { REPORT_DAYS, UsageOverview } from "@/components/usage-overview"
import { balanceText } from "@/lib/balance"
import { usd } from "@/lib/format"
import { RatioBadge } from "@/components/ratio-badge"
import { PeriodCell } from "@/components/period-cell"
import { PortalGroupTag } from "@/routes/groups/group-models"
import { WalletSection } from "./wallet-section"

/**
 * `/portal`: what a customer member may spend and where. Their own
 * quota first (it is what stops their API keys soonest), then the
 * account's, then the groups their API keys can use.
 */
export function PortalOverviewPage({
  returnedOrder,
}: {
  returnedOrder?: string
}) {
  const { t } = useTranslation()
  const account = useQuery(portalAccountQuery)
  // The account's whole usage: only for those who see all its spend.
  const seeSpend = usePortalCan("seeAllApiKeys")
  const manageWallet = usePortalCan("manageSettings")
  const usage = useQuery({
    ...portalDailyUsageQuery(REPORT_DAYS),
    enabled: seeSpend,
  })
  if (account.error)
    return <QueryError error={account.error} retry={account.refetch} />
  if (!account.data)
    return (
      <div className="flex flex-col gap-4">
        <Skeleton className="h-8 w-48" />
        <Skeleton className="h-40 w-full" />
      </div>
    )
  const a = account.data
  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-8">
      <PageHeader
        title={a.name}
        badge={
          <AccountKindBadge
            kind={a.kind}
            members={a.members}
            limit={a.member_limit}
          />
        }
        description={t("portal.overview.description")}
        actions={
          <>
            {seeSpend && (
              <Button variant="outline" asChild>
                <Link to="/portal/reports">
                  <BarChart3 data-icon="inline-start" />
                  {t("accounts.monthly")}
                </Link>
              </Button>
            )}
            <Button asChild>
              <Link to="/portal/api-keys">
                <KeyRound data-icon="inline-start" />
                {t("portal.overview.toApiKeys")}
              </Link>
            </Button>
          </>
        }
      />
      {!a.enabled && (
        <Alert variant="destructive">
          <AlertDescription>{t("portal.overview.disabled")}</AlertDescription>
        </Alert>
      )}
      <Limits account={a} now={account.dataUpdatedAt} />
      {manageWallet && (
        <WalletSection
          key={a.id}
          account={a.id}
          enabled={a.enabled}
          returnedOrder={returnedOrder}
        />
      )}
      {seeSpend &&
        (usage.error ? (
          <QueryError error={usage.error} retry={usage.refetch} />
        ) : (
          <UsageOverview report={usage.data} loading={usage.isPending} />
        ))}
      <Separator />
      <section className="flex flex-col gap-3">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="flex flex-col gap-1">
            <h2 className="text-base font-medium">
              {t("portal.overview.groups")}
            </h2>
            <p className="text-sm text-muted-foreground">
              {t("portal.overview.groupsHint")}
            </p>
          </div>
          <Button variant="outline" size="sm" asChild>
            <Link to="/portal/groups">{t("portal.groups.view")}</Link>
          </Button>
        </div>
        {a.groups.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            {t("portal.overview.noGroups")}
          </p>
        ) : (
          <ul className="divide-y rounded-md border bg-card">
            {a.groups.map((g) => (
              <li key={g.id} className="flex items-center gap-3 px-3 py-2.5">
                <PortalGroupTag group={g} />
                <span className="min-w-0 flex-1 truncate text-sm text-muted-foreground">
                  {g.description}
                </span>
                <RatioBadge ppm={g.price_ratio} />
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  )
}

/** The member's quota beside the account's, as two columns of figures. */
function Limits({ account: a, now }: { account: PortalAccount; now: number }) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const me = a.me
  // One person's account: their own quota would only repeat it.
  const personal = a.kind === "personal"
  return (
    <div
      className={
        personal
          ? "grid gap-x-12 gap-y-6"
          : "grid gap-x-12 gap-y-6 sm:grid-cols-2"
      }
    >
      {!personal && (
        <Column
          title={t("portal.overview.mine")}
          spent={usd(me.spent, lang)}
          total={me.quota === null ? null : usd(me.quota, lang)}
          period={me.period !== null && <PeriodCell account={me} now={now} />}
          empty={
            me.period === null && me.quota === null
              ? t("portal.overview.mineUnlimited")
              : undefined
          }
        />
      )}
      <Column
        title={t("portal.overview.account")}
        spent={usd(a.spent, lang)}
        total={a.quota === null ? null : usd(a.quota, lang)}
        period={a.period !== null && <PeriodCell account={a} now={now} />}
        extra={
          a.billing === "prepaid"
            ? t("portal.overview.balance", { balance: usd(a.balance, lang) })
            : a.balance !== 0
              ? `${t("portal.overview.postpaid")} · ${balanceText(t, a.balance, a.billing, lang)}`
              : t("portal.overview.postpaid")
        }
      />
    </div>
  )
}

function Column({
  title,
  spent,
  total,
  period,
  extra,
  empty,
}: {
  title: string
  spent: string
  total: string | null
  period: React.ReactNode
  extra?: string
  empty?: string
}) {
  const { t } = useTranslation()
  return (
    <section className="flex flex-col gap-3">
      <h2 className="text-sm text-muted-foreground">{title}</h2>
      <p className="text-2xl font-semibold tracking-tight tabular-nums">
        {spent}
        {total !== null && (
          <span className="text-base font-normal text-muted-foreground">
            {" "}
            / {total}
          </span>
        )}
      </p>
      <span className="-mt-2 text-xs text-muted-foreground">
        {t("portal.overview.spentInAll")}
      </span>
      {period}
      {empty && <p className="text-sm text-muted-foreground">{empty}</p>}
      {extra && <p className="text-sm">{extra}</p>}
    </section>
  )
}
