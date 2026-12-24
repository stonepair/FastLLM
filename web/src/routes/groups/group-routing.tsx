import { useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { ArrowUpRight, Route } from "lucide-react"
import { useTranslation } from "react-i18next"

import { recentGroupRoutesQuery } from "@/api/logs"
import type { Group, RequestLog, Upstream } from "@/api/types"
import { ClientAgent } from "@/components/client-agent"
import { QueryError } from "@/components/query-error"
import { RoutingTimeline } from "@/components/routing-timeline"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import { Skeleton } from "@/components/ui/skeleton"
import { relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { DOT, TONE, healthOf, levelLabel } from "@/routes/upstreams/health"

const HOUR = 3_600_000

export function GroupRouting({
  group,
  upstreams,
  now,
}: {
  group: Group
  upstreams: Upstream[]
  now: number
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const [selectedId, setSelectedId] = useState<number>()
  // Keep the cache key stable across refreshes within the hour.
  const since = Math.floor(now / HOUR) * HOUR - 24 * HOUR
  const recent = useQuery(recentGroupRoutesQuery(group.id, since))
  const rows = (recent.data ?? []).filter(
    (log) => log.created_at >= now - 24 * HOUR
  )
  const selected = rows.find((log) => log.id === selectedId) ?? rows[0]
  const lastChannel = selected?.attempts ? selected.upstream_id : null

  const byId = new Map(upstreams.map((channel) => [channel.id, channel]))
  const ordered = [...group.upstreams].sort(
    (a, b) => b.priority - a.priority || b.weight - a.weight || a.id - b.id
  )
  const levels = [...new Set(ordered.map((member) => member.priority))]

  return (
    <div className="flex flex-col gap-5">
      <Card>
        <CardHeader>
          <CardTitle>{t("routing.channels")}</CardTitle>
          <CardDescription>{t("routing.defaultOrder")}</CardDescription>
        </CardHeader>
        <CardContent>
          {ordered.length === 0 && (
            <p className="py-2 text-muted-foreground">
              {t("routing.noChannels")}
            </p>
          )}
          {levels.map((priority, rank) => (
            <section key={priority} className="mb-4 last:mb-0">
              <h3 className="mb-1.5 text-xs font-medium text-muted-foreground">
                {levelLabel(t, rank)}
              </h3>
              <ul className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,24rem),1fr))] gap-2">
                {ordered
                  .filter((member) => member.priority === priority)
                  .map((member) => {
                    const channel = byId.get(member.id)
                    if (!channel) return null
                    const health = healthOf(channel, now)
                    const status =
                      health === "healthy" && !channel.runtime.serving
                        ? t("routing.unavailable")
                        : t(`upstreams.status.${health}`)
                    const chosen = channel.id === lastChannel
                    return (
                      <li
                        key={channel.id}
                        className={cn(
                          "flex flex-wrap items-center justify-between gap-x-3 gap-y-1 rounded-md border bg-background px-3 py-2",
                          chosen && "border-primary/50 bg-primary/5"
                        )}
                      >
                        <span className="flex min-w-0 items-center gap-2 font-medium">
                          <span
                            className={cn(
                              "size-2 shrink-0 rounded-full",
                              health === "healthy" && !channel.runtime.serving
                                ? DOT.muted
                                : DOT[TONE[health]]
                            )}
                          />
                          <span className="break-all">{channel.name}</span>
                        </span>
                        <span className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                          {chosen && (
                            <Badge variant="outline">
                              {t("routing.picked")}
                            </Badge>
                          )}
                          <span>{status}</span>
                          {health === "cooling" &&
                            channel.runtime.cooling_until !== null && (
                              <span>
                                {t("routing.coolingUntil", {
                                  time: relativeTime(
                                    channel.runtime.cooling_until,
                                    lang,
                                    now
                                  ),
                                })}
                              </span>
                            )}
                          {channel.runtime.in_flight > 0 && (
                            <span>
                              {t("routing.inFlight", {
                                count: channel.runtime.in_flight,
                              })}
                            </span>
                          )}
                        </span>
                      </li>
                    )
                  })}
              </ul>
            </section>
          ))}
        </CardContent>
      </Card>

      <Card>
        <CardHeader className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1">
            <CardTitle>{t("routing.recent")}</CardTitle>
            <CardDescription>{t("routing.recentHint")}</CardDescription>
          </div>
          <Button asChild variant="outline" size="sm">
            <Link to="/logs" search={{ group: group.id }}>
              {t("routing.viewAll")} <ArrowUpRight />
            </Link>
          </Button>
        </CardHeader>
        <CardContent>
          {recent.isPending ? (
            <Skeleton className="h-28" />
          ) : recent.isError && !recent.data ? (
            <QueryError error={recent.error} retry={recent.refetch} />
          ) : !selected ? (
            <div className="flex items-center gap-2 rounded-md border border-dashed px-4 py-6 text-muted-foreground">
              <Route className="size-4 shrink-0" />
              {t("routing.empty")}
            </div>
          ) : (
            <div className="grid gap-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.5fr)]">
              <ul className="flex max-h-80 min-w-0 flex-col gap-1.5 overflow-y-auto p-px">
                {rows.map((log) => (
                  <li key={log.id}>
                    <RequestPicker
                      log={log}
                      selected={log.id === selected.id}
                      onSelect={() => setSelectedId(log.id)}
                    />
                  </li>
                ))}
              </ul>
              <div className="min-w-0 rounded-md border bg-background p-3 sm:p-4">
                <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
                  <h3 className="font-medium">{t("routing.details")}</h3>
                  {selected.request_id && (
                    <Button asChild variant="ghost" size="sm">
                      <Link
                        to="/logs"
                        search={{ request: selected.request_id }}
                      >
                        {t("routing.viewRequest")} <ArrowUpRight />
                      </Link>
                    </Button>
                  )}
                </div>
                <RoutingTimeline log={selected} />
              </div>
            </div>
          )}
        </CardContent>
      </Card>
    </div>
  )
}

function RequestPicker({
  log,
  selected,
  onSelect,
}: {
  log: RequestLog
  selected: boolean
  onSelect: () => void
}) {
  const { i18n } = useTranslation()
  const time = new Date(log.created_at).toLocaleTimeString(i18n.language)
  return (
    <button
      type="button"
      onClick={onSelect}
      aria-pressed={selected}
      className={cn(
        "grid w-full grid-cols-[minmax(0,1fr)_auto] gap-x-2 gap-y-1 rounded-md border px-3 py-2 text-left hover:bg-accent focus-visible:outline-ring",
        selected ? "border-primary/50 bg-primary/5" : "border-transparent"
      )}
    >
      <span className="truncate font-mono text-xs" title={log.model}>
        {log.model}
      </span>
      <Badge
        variant="outline"
        className={
          log.status >= 400 || log.outcome !== "complete"
            ? "tone-danger"
            : "tone-success"
        }
      >
        {log.status}
      </Badge>
      <span className="flex min-w-0 items-center gap-2 text-xs text-muted-foreground">
        {log.client && <ClientAgent client={log.client} system={false} />}
        <span className="truncate">{log.upstream_name}</span>
      </span>
      <time
        className="text-xs text-muted-foreground tabular-nums"
        dateTime={new Date(log.created_at).toISOString()}
      >
        {time}
      </time>
    </button>
  )
}
