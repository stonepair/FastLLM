/** An account's audit history. */

import { useMemo } from "react"
import { useTranslation } from "react-i18next"

import { userHistoryQuery } from "@/api/accounts"
import type { User } from "@/api/types"
import {
  type FieldLabels,
  PagedAuditHistory,
} from "@/components/audit-timeline"

export function AccountHistory({
  account,
  groupNames,
}: {
  account: User
  groupNames: Map<number, string>
}) {
  const { t } = useTranslation()
  const fields: FieldLabels = useMemo(
    () => ({
      labels: {
        name: "accounts.form.name",
        remark: "accounts.form.remark",
        enabled: "accounts.form.enabled",
        billing: "accounts.form.sectionBilling",
        balance: "accounts.col.balance",
        quota: "accounts.form.totalQuota",
        period: "accounts.form.period",
        period_quota: "accounts.form.periodQuota",
        alert_at: "accounts.form.alertAt",
        rpm_limit: "accounts.form.rpmLimit",
        tpm_limit: "accounts.form.tpmLimit",
        groups: "accounts.form.sectionGroups",
      },
      format: (field, v) => {
        if (
          (field === "balance" ||
            field === "quota" ||
            field === "period_quota") &&
          typeof v === "number"
        )
          return `$${v / 1_000_000}`
        if (field === "billing")
          return v === "postpaid"
            ? t("accounts.postpaid")
            : t("accounts.prepaid")
        if (field === "period")
          return typeof v === "string"
            ? t(`accounts.periodName.${v as "day" | "week" | "month"}`)
            : t("accounts.form.periodNone")
        if (field === "alert_at" && typeof v === "number") return `${v}%`
        if (field === "groups" && Array.isArray(v))
          return v.length === 0
            ? "—"
            : v.map((g) => groupNames.get(Number(g)) ?? `#${g}`).join("、")
        return undefined
      },
    }),
    [t, groupNames]
  )
  return (
    <PagedAuditHistory
      query={userHistoryQuery(account.id)}
      fields={fields}
      pageKey="history-account"
    />
  )
}
