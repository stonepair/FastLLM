import { useState } from "react"
import { keepPreviousData, useQuery } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { Landmark, Wallet } from "lucide-react"
import { useTranslation } from "react-i18next"

import { accountUsageQuery, usersQuery } from "@/api/accounts"
import { groupsQuery } from "@/api/groups"
import type { UsageReportView, User } from "@/api/types"
import { useCanWrite, useIsPlatformOwner } from "@/app/can"
import { useCrumbs } from "@/app/crumbs"
import { AccountKindBadge, AccountKindIcon } from "@/components/account-kind"
import {
  DeletePageButton,
  DetailHeader,
  DetailSkeleton,
  HistoryPageButton,
  HistorySheet,
  SettingsPageButton,
  type Period,
  reportTotals,
  StatStrip,
  UsageSection,
} from "@/components/detail-page"
import { QueryError } from "@/components/query-error"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { dateTime, percent, usd } from "@/lib/format"
import { balanceAlarming, balanceText } from "@/lib/balance"
import { cn } from "@/lib/utils"
import { AccountHistory } from "./account-history"
import { AccountMembers } from "./account-members"
import { DeleteAccountDialog, TopUpDialog } from "./account-dialogs"
import { PaymentOrders } from "@/routes/portal/payment-orders"
import { AccountSettingsDialog, GroupsTab, QuotaTab } from "./account-settings"

/**
 * `/users/$id`: one account, personal or team. Its balance and what it
 * has spent; a team's members; its quotas and its groups, each edited in
 * a tab of its own. Its name, notes and tags are in the "Settings"
 * dialog, its changes in a drawer, both from the header.
 */
/** The account page's tabs: the account itself, a team's members, its
 * billing and quotas, and the groups it may use. */
export const ACCOUNT_TABS = ["overview", "members", "quota", "groups"] as const
export type AccountTab = (typeof ACCOUNT_TABS)[number]

export function AccountDetailPage({
  id,
  tab = "overview",
  onTab = () => {},
  editing = false,
  onEditing = () => {},
  history = false,
  onHistory = () => {},
}: {
  /** The account's short id, from the address. */
  id: string
  /** The open tab, kept in the address (`?tab=quota`). */
  tab?: AccountTab
  onTab?: (tab: AccountTab) => void
  /** The settings dialog is open (`?edit=1`). */
  editing?: boolean
  onEditing?: (open: boolean) => void
  /** The history drawer is open (`?history=1`). */
  history?: boolean
  onHistory?: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const users = useQuery(usersQuery)
  if (users.error)
    return <QueryError error={users.error} retry={users.refetch} />
  if (!users.data) return <DetailSkeleton />
  const account = users.data.find((u) => u.sid === id)
  if (!account)
    return (
      <Empty>
        <EmptyHeader>
          <EmptyTitle>{t("notFound.title")}</EmptyTitle>
          <EmptyDescription>{t("accounts.noMatch")}</EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Button asChild variant="outline">
            <Link to="/users">{t("accounts.form.back")}</Link>
          </Button>
        </EmptyContent>
      </Empty>
    )
  return (
    <Detail
      key={account.id}
      account={account}
      now={users.dataUpdatedAt}
      tab={tab}
      onTab={onTab}
      editing={editing}
      onEditing={onEditing}
      history={history}
      onHistory={onHistory}
    />
  )
}

function Detail({
  account: a,
  now,
  tab,
  onTab,
  editing,
  onEditing,
  history,
  onHistory,
}: {
  account: User
  now: number
  tab: AccountTab
  onTab: (tab: AccountTab) => void
  editing: boolean
  onEditing: (open: boolean) => void
  history: boolean
  onHistory: (open: boolean) => void
}) {
  const { t } = useTranslation()
  useCrumbs({ label: a.name })
  const canWrite = useCanWrite("accounts")
  const isOwner = useIsPlatformOwner()
  const navigate = useNavigate()
  const [hours, setHours] = useState<Period>(7 * 24)
  const [topping, setTopping] = useState(false)
  const [deleting, setDeleting] = useState(false)
  const usage = useQuery({
    ...accountUsageQuery(a.id, hours),
    placeholderData: keepPreviousData,
  })
  const groups = useQuery(groupsQuery)
  const prepaid = a.billing === "prepaid"

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-6">
      <DetailHeader
        icon={<AccountKindIcon kind={a.kind} />}
        iconClassName={
          a.kind === "team"
            ? "border-transparent bg-primary/10"
            : "border-transparent bg-muted"
        }
        title={a.name}
        badges={
          <>
            <AccountKindBadge
              kind={a.kind}
              members={a.members}
              limit={a.member_limit}
            />
            <Badge variant="outline">
              {t(prepaid ? "accounts.prepaid" : "accounts.postpaid")}
            </Badge>
            {a.admin && (
              <Badge variant="secondary">{t("apiKeys.adminAccount")}</Badge>
            )}
            {a.org && (
              <Badge variant="outline" asChild>
                <Link to="/orgs/$id" params={{ id: a.org.sid }}>
                  <Landmark />
                  {a.org.name}
                </Link>
              </Badge>
            )}
            {!a.enabled && (
              <Badge variant="outline" className="text-muted-foreground">
                {t("accounts.disabled")}
              </Badge>
            )}
          </>
        }
        subtitle={
          a.remark ??
          t("accountDetail.since", { when: dateTime(a.created_at * 1000) })
        }
        actions={
          <>
            {canWrite && (
              <Button variant="outline" onClick={() => setTopping(true)}>
                <Wallet data-icon="inline-start" />
                {t("accounts.topUp")}
              </Button>
            )}
            {isOwner && <HistoryPageButton onOpen={() => onHistory(true)} />}
            {canWrite && (
              <>
                <SettingsPageButton onOpen={() => onEditing(true)} />
                <DeletePageButton onDelete={() => setDeleting(true)} />
              </>
            )}
          </>
        }
      />

      {/* A tab one may not see, from an old link, opens the overview. */}
      <Tabs
        value={tab === "members" && a.kind !== "team" ? "overview" : tab}
        onValueChange={(v) => onTab(v as AccountTab)}
      >
        <TabsList variant="line">
          <TabsTrigger value="overview">
            {t("accountDetail.tabOverview")}
          </TabsTrigger>
          {a.kind === "team" && (
            <TabsTrigger value="members">
              {t("accountDetail.tabMembers")}
            </TabsTrigger>
          )}
          <TabsTrigger value="quota">{t("accountDetail.tabQuota")}</TabsTrigger>
          <TabsTrigger value="groups">
            {t("accountDetail.tabGroups")}
          </TabsTrigger>
        </TabsList>
        <TabsContent value="overview" className="flex flex-col gap-6 pt-4">
          <Stats account={a} report={usage.data} />

          <UsageSection report={usage} hours={hours} onHours={setHours} />
          {isOwner && <PaymentOrders key={a.id} account={a.id} platform />}
        </TabsContent>
        {a.kind === "team" && (
          <TabsContent value="members" className="flex flex-col gap-3 pt-4">
            <AccountMembers
              base={{ kind: "platform", account: a.id }}
              canManage={canWrite}
              canManageOwners={canWrite}
            />
          </TabsContent>
        )}
        <TabsContent value="quota" className="pt-4">
          <QuotaTab account={a} now={now} />
        </TabsContent>
        <TabsContent value="groups" className="pt-4">
          <GroupsTab account={a} />
        </TabsContent>
      </Tabs>
      <AccountSettingsDialog
        account={a}
        open={editing}
        onOpenChange={onEditing}
      />
      {isOwner && (
        <HistorySheet open={history} onOpenChange={onHistory}>
          <AccountHistory
            account={a}
            groupNames={new Map((groups.data ?? []).map((g) => [g.id, g.name]))}
          />
        </HistorySheet>
      )}
      {topping && <TopUpDialog account={a} onClose={() => setTopping(false)} />}
      <DeleteAccountDialog
        account={deleting ? a : null}
        onClose={() => setDeleting(false)}
        onDeleted={() => void navigate({ to: "/users", replace: true })}
      />
    </div>
  )
}

/** The balance (for postpaid what is owed or in credit; lifetime spend
 * is on the billing card), and the period's usage. */
function Stats({
  account: a,
  report,
}: {
  account: User
  report: UsageReportView | undefined
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const { requests, failed, cost } = reportTotals(report)
  return (
    <StatStrip
      stats={[
        {
          label: t("accounts.col.balance"),
          value: (
            <span
              className={cn(
                balanceAlarming(a.balance, a.billing) && "text-destructive"
              )}
            >
              {balanceText(t, a.balance, a.billing, lang)}
            </span>
          ),
        },
        {
          label: t("accountDetail.periodSpend"),
          value: report ? usd(cost, lang) : null,
        },
        {
          label: t("detail.requests"),
          value: report ? requests.toLocaleString(lang) : null,
        },
        {
          label: t("detail.successRate"),
          value: report
            ? requests === 0
              ? "—"
              : percent(requests - failed, requests)
            : null,
        },
      ]}
    />
  )
}
