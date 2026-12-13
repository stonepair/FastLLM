import { useTranslation } from "react-i18next"

import type { RateNow } from "@/api/types"
import { cn } from "@/lib/utils"

/**
 * An API key's or account's per-minute limits, each with what this minute
 * has used: `12 / 60 req/min`. Turns amber from 80% so a caller close to
 * its limit stands out.
 */
export function RateLimitCell({
  rpm,
  tpm,
  now,
}: {
  rpm: number | null
  tpm: number | null
  now: RateNow
}) {
  const { t, i18n } = useTranslation()
  if (rpm === null && tpm === null) {
    return (
      <span className="text-sm text-muted-foreground">{t("rate.none")}</span>
    )
  }
  const n = (v: number) => v.toLocaleString(i18n.language)
  const line = (used: number, limit: number, key: "rate.rpm" | "rate.tpm") => (
    <span className={cn(used >= limit * 0.8 && "text-warning")}>
      {t(key, { used: n(used), limit: n(limit) })}
    </span>
  )
  return (
    <div className="flex flex-col gap-0.5 text-sm tabular-nums">
      {rpm !== null && line(now.requests, rpm, "rate.rpm")}
      {tpm !== null && line(now.tokens, tpm, "rate.tpm")}
    </div>
  )
}
