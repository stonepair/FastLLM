import { useTranslation } from "react-i18next"

import type { User } from "@/api/types"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { percent, relativeTime, usd } from "@/lib/format"
import { cn } from "@/lib/utils"

/**
 * The period quota as "Monthly $120 / $500" with a bar: accent below the
 * alert line, amber past it, red when spent. Says when it resets.
 */
export function PeriodCell({
  account: u,
  now,
}: {
  /** An account, or anything else with a period quota (a member). */
  account: Pick<
    User,
    "period" | "period_quota" | "period_spent" | "period_ends_at"
  > & { alert_at?: number }
  now: number
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  if (u.period === null || u.period_quota === null)
    return (
      <span className="text-sm text-muted-foreground">
        {t("accounts.noPeriod")}
      </span>
    )
  const used = u.period_quota === 0 ? 1 : u.period_spent / u.period_quota
  const over = used >= 1
  const alert = !over && used * 100 >= (u.alert_at ?? 80)
  const name = t(`accounts.periodName.${u.period as "day" | "week" | "month"}`)
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <div className="flex w-44 flex-col gap-1.5">
          <span className="text-sm tabular-nums">
            {t("accounts.periodOf", {
              period: name,
              spent: usd(u.period_spent, lang),
              quota: usd(u.period_quota, lang),
            })}
          </span>
          <div className="h-1 overflow-hidden rounded-full bg-muted">
            <div
              className={cn(
                "h-full rounded-full",
                over ? "bg-destructive" : alert ? "bg-warning" : "bg-primary"
              )}
              style={{ width: `${Math.min(100, used * 100)}%` }}
            />
          </div>
        </div>
      </TooltipTrigger>
      <TooltipContent>
        {over
          ? t("accounts.exhausted")
          : alert
            ? t("accounts.overAlert", { percent: percent(used, 1) })
            : percent(used, 1)}
        {u.period_ends_at !== null &&
          ` · ${t("accounts.resetsAt", {
            when: relativeTime(u.period_ends_at * 1000, lang, now),
          })}`}
      </TooltipContent>
    </Tooltip>
  )
}
