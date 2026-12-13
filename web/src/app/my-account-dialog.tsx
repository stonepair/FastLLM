/**
 * The account the signed-in person pays from, opened from the header's
 * balance: its balance or spend, its caps and this period's use. Only
 * one's own account, from `/me/account`, which anyone signed in may
 * read; the accounts pages, with everyone's, stay for the platform.
 */

import { useState } from "react"
import { Wallet } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { MyAccount } from "@/api/types"
import { AccountKindBadge } from "@/components/account-kind"
import { PeriodCell } from "@/components/period-cell"
import { SpendBar } from "@/components/spend-bar"
import { balanceAlarming, balanceText } from "@/lib/balance"
import { money } from "@/lib/format"
import { cn } from "@/lib/utils"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"

export function MyAccountDialog({
  account: a,
  onOpenChange,
}: {
  account: MyAccount
  onOpenChange: (open: boolean) => void
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  // When the dialog opened, for the period's reset time.
  const [now] = useState(() => Date.now())
  const prepaid = a.billing === "prepaid"
  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent className="gap-6 p-6 sm:max-w-md">
        <DialogHeader className="flex-row items-center gap-3">
          <span className="flex size-10 shrink-0 items-center justify-center rounded-full tone-info">
            <Wallet className="size-5" />
          </span>
          <div className="flex min-w-0 flex-col gap-1">
            <DialogTitle className="truncate">{a.name}</DialogTitle>
            <DialogDescription className="flex flex-wrap items-center gap-1.5">
              <AccountKindBadge kind={a.kind} />
              <span className="rounded-md border px-1.5 py-0.5 text-xs text-muted-foreground">
                {t(prepaid ? "myAccount.prepaid" : "myAccount.postpaid")}
              </span>
              {!a.enabled && (
                <span className="rounded-md border-0 tone-danger px-1.5 py-0.5 text-xs ring-1 ring-inset">
                  {t("myAccount.disabled")}
                </span>
              )}
            </DialogDescription>
          </div>
        </DialogHeader>

        {/* The one figure that matters: what is left, or what was spent. */}
        <div className="flex flex-col gap-1 rounded-lg bg-muted/40 px-5 py-4">
          <span className="text-xs text-muted-foreground">
            {t(prepaid ? "myAccount.balance" : "myAccount.spent")}
          </span>
          <span
            className={cn(
              "text-3xl font-semibold tracking-tight tabular-nums",
              prepaid && a.balance <= 0 && "text-destructive"
            )}
          >
            {money(prepaid ? a.balance : a.spent, lang)}
          </span>
        </div>

        <dl className="flex flex-col divide-y text-sm">
          {/* Postpaid: what is owed, or credit left from prepaid days. */}
          {!prepaid && a.balance !== 0 && (
            <Row label={t("myAccount.balance")}>
              <span
                className={cn(
                  "tabular-nums",
                  balanceAlarming(a.balance, a.billing) && "text-destructive"
                )}
              >
                {balanceText(t, a.balance, a.billing, lang)}
              </span>
            </Row>
          )}
          {(prepaid || a.quota !== null) && (
            <Row label={t("myAccount.spent")}>
              <span className="tabular-nums">
                {money(a.spent, lang)}
                {a.quota !== null && (
                  <span className="text-muted-foreground">
                    {" "}
                    / {money(a.quota, lang)}
                  </span>
                )}
              </span>
              {a.quota !== null && <SpendBar spent={a.spent} limit={a.quota} />}
            </Row>
          )}
          <Row label={t("myAccount.period")}>
            <PeriodCell account={a} now={now} />
          </Row>
        </dl>
      </DialogContent>
    </Dialog>
  )
}

/** A label on the left, its figures on the right. */
function Row({
  label,
  children,
}: {
  label: string
  children: React.ReactNode
}) {
  return (
    <div className="flex items-center justify-between gap-6 py-3 first:pt-0 last:pb-0">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="flex flex-col items-end gap-1.5">{children}</dd>
    </div>
  )
}
