import { useTranslation } from "react-i18next"

import type { RequestLog } from "@/api/types"
import { Badge } from "@/components/ui/badge"
import { duration } from "@/lib/format"
import { cn } from "@/lib/utils"

export function RoutingTimeline({ log }: { log: RequestLog }) {
  const { t } = useTranslation()
  if (!log.route) return null
  const outcome = log.outcome as
    "complete" | "upstream_error" | "client_gone" | "gateway_error"
  const ok = log.status < 400 && outcome === "complete"

  return (
    <div className="min-w-0 space-y-3">
      <ol className="ml-1.5 border-l">
        {log.route.steps.map((step, index) => (
          <li
            key={index}
            className="relative grid gap-x-3 gap-y-0.5 pb-3 pl-4 last:pb-0 sm:grid-cols-[minmax(0,1fr)_auto]"
          >
            <span
              aria-hidden="true"
              className={cn(
                "absolute top-1.5 -left-1 size-2 rounded-full ring-2 ring-card",
                step.reason === "response"
                  ? "bg-primary"
                  : step.elapsed_ms === null
                    ? "bg-muted-foreground/50"
                    : "bg-warning"
              )}
            />
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <span className="font-medium break-all">
                {step.upstream_name}
              </span>
              {step.sticky && (
                <Badge variant="outline">{t("routing.sticky")}</Badge>
              )}
            </div>
            <span className="row-start-3 text-xs text-muted-foreground tabular-nums sm:row-start-auto">
              {step.status !== null && <span>{step.status}</span>}
              {step.status !== null && step.elapsed_ms !== null && " · "}
              {step.elapsed_ms !== null && duration(step.elapsed_ms)}
            </span>
            <p className="min-w-0 text-xs text-muted-foreground">
              {t(`routing.reason.${step.reason}`, {
                defaultValue: t("routing.reason.other"),
              })}
            </p>
          </li>
        ))}
      </ol>
      {log.route.omitted > 0 && (
        <p className="text-xs text-muted-foreground">
          {t("routing.omitted", { count: log.route.omitted })}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2 border-t pt-3 text-xs">
        <span className="font-medium">{t("routing.result")}</span>
        {log.attempts > 0 && log.upstream_name && (
          <span className="break-all">{log.upstream_name}</span>
        )}
        <Badge
          variant="outline"
          className={ok ? "tone-success" : "tone-danger"}
        >
          {log.status} · {t(`logs.outcome.${outcome}`)}
        </Badge>
        <span className="text-muted-foreground tabular-nums">
          {duration(log.duration_ms)}
        </span>
      </div>
    </div>
  )
}
