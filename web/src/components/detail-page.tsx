/**
 * Building blocks of a read-only detail page (an API key, an upstream, a
 * group, an account): a strip of figures, cards of labelled values with
 * an Edit that opens that part of the form, a usage section over a
 * chosen period, the latest requests, and a place to delete it.
 *
 * Each page picks the blocks that suit what it shows.
 */

import { type ReactNode, useState } from "react"
import {
  type UseQueryResult,
  useInfiniteQuery,
  useQuery,
} from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { ArrowRight, History, Pencil, Settings2, Trash2 } from "lucide-react"
import { useTranslation } from "react-i18next"

import { upstreamsQuery } from "@/api/upstreams"
import { type LogFilters, requestLogsQuery } from "@/api/logs"
import type { LatencyView, RequestLog, UsageReportView } from "@/api/types"
import { QueryError } from "@/components/query-error"
import { showFrom } from "@/components/responsive"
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
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Table,
  TableBody,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  METRICS,
  type Metric,
  minusDays,
  UsageBars,
} from "@/components/usage-overview"
import { duration } from "@/lib/format"
import { cn } from "@/lib/utils"
import { LogRow } from "@/components/log-row"

/** What the request log can be narrowed to from a detail page. */
export type LogSearch = {
  api_key?: number
  group?: number
  upstream?: number
  account?: number
}

/** Periods a usage report covers, in hours: within the default log
 * retention. */
export const PERIODS = [24, 7 * 24, 30 * 24] as const
export type Period = (typeof PERIODS)[number]
/** Recent requests shown on a page; the rest are in the request log. */
const RECENT = 10

/** The loading state of a detail page. */
export function DetailSkeleton() {
  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-4">
      <Skeleton className="h-10 w-64" />
      <Skeleton className="h-24 w-full" />
      <Skeleton className="h-64 w-full" />
    </div>
  )
}

/** The page's title line: an icon or tile, the name, badges beside it,
 * a line under it, and the page's actions on the right. */
export function DetailHeader({
  icon,
  iconClassName,
  title,
  badges,
  subtitle,
  actions,
}: {
  icon?: React.ReactNode
  iconClassName?: string
  title: string
  badges?: React.ReactNode
  subtitle?: React.ReactNode
  actions?: React.ReactNode
}) {
  return (
    <div className="flex flex-wrap items-start justify-between gap-3">
      <div className="flex min-w-0 items-center gap-3">
        {icon && (
          // Match the title, gap and subtitle (7 + 1.5 + 5). A group can show several logos.
          <div
            className={cn(
              "flex h-13.5 min-w-13.5 shrink-0 items-center justify-center overflow-hidden rounded-xl border bg-card text-muted-foreground [&>svg]:size-6",
              iconClassName
            )}
          >
            {icon}
          </div>
        )}
        <div className="flex min-w-0 flex-col gap-1.5">
          <h1 className="flex flex-wrap items-center gap-2 text-xl font-semibold tracking-tight">
            <span className="truncate">{title}</span>
            {badges}
          </h1>
          {subtitle && (
            <div className="flex min-h-5 flex-wrap items-center gap-1 text-sm wrap-anywhere text-muted-foreground">
              {subtitle}
            </div>
          )}
        </div>
      </div>
      {actions && <div className="flex items-center gap-2">{actions}</div>}
    </div>
  )
}

/** One figure of the strip; `null` while it loads. */
export type Stat = { label: string; value: React.ReactNode | null }

/** A row of headline figures. */
export function StatStrip({ stats }: { stats: Stat[] }) {
  return (
    <div
      className={cn(
        "grid grid-cols-2 rounded-md border bg-card @3xl/main:divide-x",
        stats.length >= 4 ? "@3xl/main:grid-cols-4" : "@3xl/main:grid-cols-3"
      )}
    >
      {stats.map((s) => (
        <div key={s.label} className="flex flex-col gap-1 px-4 py-3">
          <span className="text-xs text-muted-foreground">{s.label}</span>
          {s.value === null ? (
            <Skeleton className="h-7 w-16" />
          ) : (
            <span className="text-xl font-semibold tabular-nums">
              {s.value}
            </span>
          )}
        </div>
      ))}
    </div>
  )
}

/** Requests, spend and success rate over a report's period. */
export function reportTotals(report: UsageReportView | undefined) {
  let requests = 0
  let failed = 0
  let cost = 0
  for (const m of report?.models ?? []) {
    requests += m.requests
    failed += m.failed
    cost += m.cost
  }
  return { requests, failed, cost }
}

/** One label and value of a card's list. */
export function Row({
  label,
  children,
}: {
  label: React.ReactNode
  children: React.ReactNode
}) {
  return (
    <div className="flex items-start justify-between gap-4 border-b py-2.5 text-sm last:border-b-0">
      <dt className="shrink-0 text-muted-foreground">{label}</dt>
      <dd className="min-w-0 text-right">{children}</dd>
    </div>
  )
}

/** A card's "Edit", opening that part of the form; hidden without
 * `onEdit` (read-only roles). */
export function EditButton({ onEdit }: { onEdit?: () => void }) {
  const { t } = useTranslation()
  if (!onEdit) return null
  return (
    <CardAction>
      <Button variant="ghost" size="sm" onClick={onEdit}>
        <Pencil data-icon="inline-start" />
        {t("detail.edit")}
      </Button>
    </CardAction>
  )
}

/** A titled card of label / value rows. */
export function InfoCard({
  title,
  description,
  onEdit,
  action,
  children,
}: {
  title: string
  description?: string
  onEdit?: () => void
  /** A control at the top right, in place of the edit button. */
  action?: React.ReactNode
  children: React.ReactNode
}) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>{title}</CardTitle>
        {description && <CardDescription>{description}</CardDescription>}
        {action ? (
          <CardAction>{action}</CardAction>
        ) : (
          <EditButton onEdit={onEdit} />
        )}
      </CardHeader>
      <CardContent>
        <dl>{children}</dl>
      </CardContent>
    </Card>
  )
}

/** The page's main "Edit" button. */
export function EditPageButton({ onEdit }: { onEdit: () => void }) {
  const { t } = useTranslation()
  return (
    <Button variant="outline" onClick={onEdit}>
      <Pencil data-icon="inline-start" />
      {t("detail.edit")}
    </Button>
  )
}

/** The page's "History": opens {@link HistorySheet}. */
export function HistoryPageButton({ onOpen }: { onOpen: () => void }) {
  const { t } = useTranslation()
  return (
    <Button variant="outline" onClick={onOpen}>
      <History data-icon="inline-start" />
      {t("detail.history")}
    </Button>
  )
}

/** The page's "Settings": opens a dialog with what is not edited on the
 * page itself (its name, notes, and the like). */
export function SettingsPageButton({ onOpen }: { onOpen: () => void }) {
  const { t } = useTranslation()
  return (
    <Button variant="outline" onClick={onOpen}>
      <Settings2 data-icon="inline-start" />
      {t("detail.settings")}
    </Button>
  )
}

/** The page's history, in a drawer from the right. Its content mounts
 * only while open, so the history loads on demand. */
export function HistorySheet({
  open,
  onOpenChange,
  children,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  children: React.ReactNode
}) {
  const { t } = useTranslation()
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent className="data-[side=right]:sm:max-w-xl">
        <SheetHeader>
          <SheetTitle>{t("detail.history")}</SheetTitle>
          <SheetDescription>{t("detail.historyHint")}</SheetDescription>
        </SheetHeader>
        <div className="min-h-0 flex-1 [scrollbar-width:thin] overflow-y-auto px-4 pb-6">
          {open && children}
        </div>
      </SheetContent>
    </Sheet>
  )
}

/** The page's "Delete", at the end of its header's buttons; it opens a
 * dialog that says what deleting does and asks again. */
export function DeletePageButton({ onDelete }: { onDelete: () => void }) {
  const { t } = useTranslation()
  return (
    <Button
      variant="outline"
      className="text-destructive hover:bg-destructive/10 hover:text-destructive"
      onClick={onDelete}
    >
      <Trash2 data-icon="inline-start" />
      {t("common.delete")}
    </Button>
  )
}

/** Picks the period a usage section covers. */
export function PeriodSelect({
  value,
  onChange,
}: {
  value: Period
  onChange: (p: Period) => void
}) {
  const { t } = useTranslation()
  return (
    <Select
      value={String(value)}
      onValueChange={(v) => onChange(Number(v) as Period)}
    >
      <SelectTrigger size="sm" aria-label={t("detail.period")}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectGroup>
          {PERIODS.map((h) => (
            <SelectItem key={h} value={String(h)}>
              {h === 24
                ? t("detail.lastHours", { count: h })
                : t("detail.lastDays", { count: h / 24 })}
            </SelectItem>
          ))}
        </SelectGroup>
      </SelectContent>
    </Select>
  )
}

/**
 * The usage section shares a period between its chart and latencies.
 */
export function UsageSection({
  report,
  hours,
  onHours,
  periodInCard = false,
}: {
  report: UseQueryResult<UsageReportView>
  hours: Period
  onHours: (p: Period) => void
  periodInCard?: boolean
}) {
  const period = <PeriodSelect value={hours} onChange={onHours} />
  const data = report.error ? undefined : report.data
  const placeholder = report.error ? (
    <QueryError error={report.error} retry={report.refetch} />
  ) : !data ? (
    <Skeleton className="h-80 w-full" />
  ) : null

  return (
    <section className="flex flex-col gap-4">
      {periodInCard ? (
        <Usage report={data} period={period} placeholder={placeholder} />
      ) : (
        <>
          <div className="flex justify-end">{period}</div>
          {data ? <Usage report={data} /> : placeholder}
        </>
      )}
    </section>
  )
}

/** The usage chart and the latencies. */
function Usage({
  report,
  period,
  placeholder,
}: {
  report?: UsageReportView
  period?: ReactNode
  placeholder?: ReactNode
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const [metric, setMetric] = useState<Metric>("requests")
  const metrics = (
    <ToggleGroup
      type="single"
      variant="outline"
      size="sm"
      value={metric}
      onValueChange={(v) => v && setMetric(v as Metric)}
      aria-label={t("overview.metric")}
    >
      {METRICS.map((m) => (
        <ToggleGroupItem key={m} value={m}>
          {t(`overview.metrics.${m}`)}
        </ToggleGroupItem>
      ))}
    </ToggleGroup>
  )
  return (
    <div className="flex flex-col gap-4">
      {report &&
        report.retention_days > 0 &&
        report.retention_days * 24 < report.hours && (
          <p className="text-sm text-muted-foreground">
            {t("detail.retention", { days: report.retention_days })}
          </p>
        )}
      <div className="grid gap-4 @4xl/main:grid-cols-[minmax(0,1fr)_20rem]">
        <Card>
          <CardHeader>
            <CardTitle>{t("detail.usage")}</CardTitle>
            <CardDescription>{t("detail.usageHint")}</CardDescription>
            <CardAction>{period ?? metrics}</CardAction>
          </CardHeader>
          <CardContent>
            {report ? (
              <>
                {period && (
                  <div className="mb-3 flex justify-end">{metrics}</div>
                )}
                <UsageBars
                  days={report.days}
                  from={minusDays(
                    report.today,
                    Math.max(0, Math.ceil(report.hours / 24) - 1)
                  )}
                  to={report.today}
                  metric={metric}
                />
              </>
            ) : (
              placeholder
            )}
          </CardContent>
        </Card>
        {report && (
          <Card>
            <CardHeader>
              <CardTitle>{t("detail.latency")}</CardTitle>
              <CardDescription>
                {t("detail.latencyHint", {
                  n: report.sampled.toLocaleString(lang),
                })}
              </CardDescription>
            </CardHeader>
            <CardContent>
              <LatencyTable latency={report.latency} />
            </CardContent>
          </Card>
        )}
      </div>
    </div>
  )
}

function ms(v: number | null): string {
  return v === null ? "—" : duration(v)
}

/** Median and P95, to the first byte and to the end. */
function LatencyTable({ latency: l }: { latency: LatencyView }) {
  const { t } = useTranslation()
  const rows = [
    {
      label: t("detail.firstByte"),
      p50: l.first_byte_p50,
      p95: l.first_byte_p95,
    },
    {
      label: t("detail.duration"),
      p50: l.duration_p50,
      p95: l.duration_p95,
    },
  ]
  return (
    <dl className="flex flex-col gap-4">
      {rows.map((r) => (
        <div key={r.label} className="flex flex-col gap-1.5">
          <dt className="text-sm text-muted-foreground">{r.label}</dt>
          <dd className="grid grid-cols-2 gap-2">
            <span className="flex flex-col">
              <span className="text-xs text-muted-foreground">
                {t("detail.p50")}
              </span>
              <span className="text-lg font-semibold tabular-nums">
                {ms(r.p50)}
              </span>
            </span>
            <span className="flex flex-col">
              <span className="text-xs text-muted-foreground">
                {t("detail.p95")}
              </span>
              <span className="text-lg font-semibold tabular-nums">
                {ms(r.p95)}
              </span>
            </span>
          </dd>
        </div>
      ))}
    </dl>
  )
}

/** The newest request time the log knows for `filters`, in Unix
 * milliseconds; 0 for none. Same query as {@link RecentRequests}, so no
 * extra fetch. */
export function useNewestRequest(filters: LogFilters): number {
  const logs = useInfiniteQuery(requestLogsQuery("platform", filters))
  return logs.data?.pages[0]?.[0]?.created_at ?? 0
}

/**
 * The latest requests, as the request log shows them, with a link to
 * the log. `showUpstream={false}` leaves out the upstream column, for a
 * page that already says which upstream it is.
 */
export function RecentRequests({
  filters,
  logSearch,
  who,
  showUpstream = true,
}: {
  filters: LogFilters
  /** The request log's filter for the same requests, for "see all". */
  logSearch: LogSearch
  /** Who sent a request, under the model. */
  who?: (r: RequestLog) => string | undefined
  showUpstream?: boolean
}) {
  const { t, i18n } = useTranslation()
  const logs = useInfiniteQuery(requestLogsQuery("platform", filters))
  const upstreams = useQuery({ ...upstreamsQuery, enabled: showUpstream })
  const rows = (logs.data?.pages[0] ?? []).slice(0, RECENT)
  const upstreamName = (id: number | null, name: string | null) =>
    name ??
    (id === null
      ? "—"
      : (upstreams.data?.find((c) => c.id === id)?.name ?? `#${id}`))
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t("detail.recent")}</CardTitle>
        <CardAction>
          <Button variant="ghost" size="sm" asChild>
            <Link to="/logs" search={logSearch}>
              {t("detail.viewAll")}
              <ArrowRight data-icon="inline-end" />
            </Link>
          </Button>
        </CardAction>
      </CardHeader>
      <CardContent>
        {logs.error ? (
          <QueryError error={logs.error} retry={logs.refetch} />
        ) : !logs.data ? (
          <Skeleton className="h-40 w-full" />
        ) : rows.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            {t("detail.noRequests")}
          </p>
        ) : (
          <div className="rounded-md border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className={cn("w-0", showFrom("md"))}>
                    <span className="sr-only">
                      {t("upstreams.filter.vendor")}
                    </span>
                  </TableHead>
                  <TableHead>{t("prices.col.model")}</TableHead>
                  <TableHead>{t("logs.col.status")}</TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("logs.col.client")}
                  </TableHead>
                  {showUpstream && (
                    <TableHead className={showFrom("xl")}>
                      {t("logs.col.upstream")}
                    </TableHead>
                  )}
                  <TableHead className={showFrom("md")}>
                    {t("logs.col.tokens")}
                  </TableHead>
                  <TableHead className={showFrom("sm")}>
                    {t("logs.col.cost")}
                  </TableHead>
                  <TableHead>{t("logs.col.latency")}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {rows.map((r) => (
                  <LogRow
                    key={r.id}
                    log={r}
                    lang={i18n.language}
                    who={who?.(r)}
                    upstream={
                      showUpstream
                        ? upstreamName(r.upstream_id, r.upstream_name)
                        : undefined
                    }
                  />
                ))}
              </TableBody>
            </Table>
          </div>
        )}
      </CardContent>
    </Card>
  )
}

/** A card of its own for the page's history. */
export function HistoryCard({ children }: { children: React.ReactNode }) {
  const { t } = useTranslation()
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t("detail.history")}</CardTitle>
        <CardDescription>{t("detail.historyHint")}</CardDescription>
      </CardHeader>
      <CardContent>{children}</CardContent>
    </Card>
  )
}
