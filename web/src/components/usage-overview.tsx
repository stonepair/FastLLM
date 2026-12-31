/**
 * The usage half of an overview page, shared by the console and a
 * customer's portal: a summary card (period total against the one
 * before, a daily chart stacked by model, the top models) and a year of
 * activity as a heatmap. Fed one `DailyUsageReport` covering a year;
 * the period picker only slices it, so switching costs no request.
 */

import { useCallback, useMemo, useState } from "react"
import { useTranslation } from "react-i18next"
import { Bar, BarChart, CartesianGrid, XAxis, YAxis } from "recharts"
import { enUS, zhCN } from "date-fns/locale"

import type { DailyUsageReport, DailyUsageView } from "@/api/types"
import {
  CalendarHeatmap,
  CalendarHeatmapBlock,
  CalendarHeatmapBody,
  CalendarHeatmapLegend,
} from "@/components/calendar-heatmap"
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import {
  type ChartConfig,
  ChartContainer,
  ChartTooltip,
  ChartTooltipContent,
} from "@/components/ui/chart"
import { Progress } from "@/components/ui/progress"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Separator } from "@/components/ui/separator"
import { ListState } from "@/components/ui/empty"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { usd } from "@/lib/format"

/** What the figures count. */
export type Metric = "requests" | "tokens" | "cost"
export const METRICS: Metric[] = ["requests", "tokens", "cost"]
/** Days the summary covers. */
const PERIODS = [7, 30, 90] as const
type Period = (typeof PERIODS)[number]
/** Days the report spans: a year, plus a period before the longest. */
export const REPORT_DAYS = 400
/** Models drawn separately in the chart; the rest are "other". */
const TOP = 5
const OTHER = "__other"

/** `YYYY-MM-DD`, `n` days before `day` (both in the gateway's zone). */
export function minusDays(day: string, n: number): string {
  const [y, m, d] = day.split("-").map(Number)
  const t = new Date(Date.UTC(y, m - 1, d - n))
  return t.toISOString().slice(0, 10)
}

/** Every day from `from` to `to`, inclusive. */
function daysBetween(from: string, to: string): string[] {
  const out: string[] = []
  for (let d = from; d <= to; d = minusDays(d, -1)) out.push(d)
  return out
}

function valueOf(
  r: { requests: number; tokens: number; cost: number },
  m: Metric
) {
  return m === "requests" ? r.requests : m === "tokens" ? r.tokens : r.cost
}

/** 1,234 · 1.2M · $0.42: a figure for `metric`. */
export function useFigure(metric: Metric) {
  const { i18n } = useTranslation()
  const lang = i18n.language
  return useMemo(() => {
    const compact = new Intl.NumberFormat(lang, {
      notation: "compact",
      maximumFractionDigits: 1,
    })
    const whole = new Intl.NumberFormat(lang)
    return {
      full: (v: number) => (metric === "cost" ? usd(v, lang) : whole.format(v)),
      short: (v: number) =>
        metric === "cost" ? usd(v, lang) : compact.format(v),
    }
  }, [metric, lang])
}

export function UsageOverview({
  report,
}: {
  report: DailyUsageReport | undefined
}) {
  const { t } = useTranslation()
  const [metric, setMetric] = useState<Metric>("requests")
  const [period, setPeriod] = useState<Period>(7)

  return (
    <div className="flex flex-col gap-6">
      <Card>
        <CardHeader>
          <CardTitle>{t("overview.summary")}</CardTitle>
          <CardDescription>{t("overview.summaryHint")}</CardDescription>
          <CardAction className="flex flex-wrap items-center gap-2">
            <Select
              value={String(period)}
              onValueChange={(v) => setPeriod(Number(v) as Period)}
            >
              <SelectTrigger size="sm" aria-label={t("overview.period")}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  {PERIODS.map((p) => (
                    <SelectItem key={p} value={String(p)}>
                      {t("overview.lastDays", { count: p })}
                    </SelectItem>
                  ))}
                </SelectGroup>
              </SelectContent>
            </Select>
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
          </CardAction>
        </CardHeader>
        <CardContent>
          <Summary report={report} metric={metric} period={period} />
        </CardContent>
      </Card>
      <Card>
        <CardHeader>
          <CardTitle>{t("overview.activity")}</CardTitle>
          <CardDescription>{t("overview.activityHint")}</CardDescription>
        </CardHeader>
        <CardContent>
          <Activity report={report} metric={metric} showStats />
        </CardContent>
      </Card>
    </div>
  )
}

/** The period's total and change, its chart, and its top models. */
function Summary({
  report,
  metric,
  period,
}: {
  report: DailyUsageReport | undefined
  metric: Metric
  period: Period
}) {
  const { t } = useTranslation()
  const fig = useFigure(metric)
  const from = report ? minusDays(report.today, period - 1) : ""
  const before = report ? minusDays(from, period) : ""

  const data = useMemo(() => {
    let total = 0
    let prior = 0
    const byModel = new Map<string, number>()
    for (const r of report?.days ?? []) {
      const v = valueOf(r, metric)
      if (r.day >= from) {
        total += v
        byModel.set(r.model, (byModel.get(r.model) ?? 0) + v)
      } else if (r.day >= before) {
        prior += v
      }
    }
    const ranked = [...byModel.entries()]
      .filter(([, v]) => v > 0)
      .sort((a, b) => b[1] - a[1])
    return { total, prior, ranked }
  }, [report, metric, from, before])

  const change =
    data.prior === 0 ? null : (data.total - data.prior) / data.prior

  return (
    <div className="grid gap-6 @4xl/main:grid-cols-[minmax(0,1fr)_18rem]">
      <div className="flex min-w-0 flex-col gap-4">
        <div className="flex flex-col gap-1">
          <span className="text-3xl font-semibold tracking-tight tabular-nums">
            {report ? fig.full(data.total) : "—"}
          </span>
          <span className="text-sm text-muted-foreground">
            {!report
              ? "—"
              : change === null
                ? t("overview.noPrior")
                : t("overview.vsPrior", {
                    change: `${change >= 0 ? "+" : ""}${Math.round(change * 100)}%`,
                  })}
          </span>
        </div>
        {report ? (
          <UsageBars
            days={report.days}
            from={from}
            to={report.today}
            metric={metric}
          />
        ) : (
          <UsageBarsState loading />
        )}
      </div>
      <div className="flex flex-col gap-3 @4xl/main:border-l @4xl/main:pl-6">
        <h3 className="text-sm font-medium">{t("overview.topModels")}</h3>
        {data.ranked.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            {report ? t("overview.noUsage") : "—"}
          </p>
        ) : (
          <ul className="flex flex-col gap-3">
            {data.ranked.slice(0, TOP).map(([model, v]) => (
              <li key={model} className="flex flex-col gap-1.5">
                <div className="flex items-baseline justify-between gap-3 text-sm">
                  <span className="truncate font-mono text-xs">
                    {model || t("overview.noModel")}
                  </span>
                  <span className="shrink-0 tabular-nums">{fig.short(v)}</span>
                </div>
                <Progress value={(v / data.total) * 100} />
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  )
}

export function UsageBarsState({ loading = false }: { loading?: boolean }) {
  const { t } = useTranslation()
  return (
    <ListState
      loading={loading}
      className="h-56 min-h-56 flex-none text-sm text-muted-foreground"
    >
      {t("overview.noUsage")}
    </ListState>
  )
}

/**
 * Usage per day from `from` to `to`, a bar each, stacked by the top
 * five models (the rest as "other").
 */
export function UsageBars({
  days,
  from,
  to,
  metric,
}: {
  days: DailyUsageView[]
  /** `YYYY-MM-DD`, inclusive. */
  from: string
  to: string
  metric: Metric
}) {
  const { t } = useTranslation()
  const fig = useFigure(metric)
  const data = useMemo(() => {
    const byModel = new Map<string, number>()
    for (const r of days) {
      if (r.day < from || r.day > to) continue
      byModel.set(r.model, (byModel.get(r.model) ?? 0) + valueOf(r, metric))
    }
    const ranked = [...byModel.entries()]
      .filter(([, v]) => v > 0)
      .sort((a, b) => b[1] - a[1])
    const top = ranked.slice(0, TOP).map(([m]) => m)
    const shown = new Set(top)
    const rows = new Map<string, Record<string, number | string>>(
      daysBetween(from, to).map((d) => [d, { day: d }])
    )
    // Series are keyed `s0`..`s5`, not by model name: the chart turns
    // keys into CSS variables, and model names hold dots and slashes.
    const series = ranked.length > TOP ? [...top, OTHER] : top
    const keyOf = new Map(series.map((m, i) => [m, `s${i}`]))
    for (const r of days) {
      const row = rows.get(r.day)
      if (!row) continue
      const key = keyOf.get(shown.has(r.model) ? r.model : OTHER)
      if (!key) continue
      row[key] = ((row[key] as number | undefined) ?? 0) + valueOf(r, metric)
    }
    return { series, rows: [...rows.values()] }
  }, [days, from, to, metric])

  const config = useMemo(() => {
    const c: ChartConfig = {}
    data.series.forEach((s, i) => {
      c[`s${i}`] = {
        label: s === OTHER ? t("overview.other") : s || t("overview.noModel"),
        // The top five models take chart slots 1–5 in order (brand blue,
        // brand green, …); the rest are one quiet "other".
        color: s === OTHER ? "var(--chart-other)" : `var(--chart-${i + 1})`,
      }
    })
    return c
  }, [data.series, t])
  const tick = (d: string) => d.slice(5).replace("-", "/")

  if (data.series.length === 0) return <UsageBarsState />
  return (
    <ChartContainer config={config} className="aspect-auto h-56 w-full">
      <BarChart data={data.rows} accessibilityLayer>
        <CartesianGrid vertical={false} />
        <XAxis
          dataKey="day"
          tickLine={false}
          axisLine={false}
          tickMargin={8}
          minTickGap={24}
          tickFormatter={tick}
        />
        <YAxis
          tickLine={false}
          axisLine={false}
          width={48}
          tickFormatter={(v: number) => fig.short(v)}
        />
        <ChartTooltip
          content={
            <ChartTooltipContent
              labelFormatter={(_, p) =>
                String((p[0]?.payload as { day?: string } | undefined)?.day)
              }
              formatter={(v, name) => (
                <div className="flex flex-1 items-center justify-between gap-3">
                  <span className="text-muted-foreground">
                    {config[String(name)]?.label ?? name}
                  </span>
                  <span className="font-mono tabular-nums">
                    {fig.full(Number(v))}
                  </span>
                </div>
              )}
            />
          }
        />
        {data.series.map((s, i) => (
          <Bar
            isAnimationActive={false}
            key={s}
            dataKey={`s${i}`}
            stackId="a"
            fill={`var(--color-s${i})`}
            radius={i === data.series.length - 1 ? [3, 3, 0, 0] : 0}
          />
        ))}
      </BarChart>
    </ChartContainer>
  )
}

/** A year of daily activity, with its streak and averages. */
export function Activity({
  report,
  metric,
  showStats = false,
  gridOnly = false,
}: {
  report: DailyUsageReport | undefined
  metric: Metric
  showStats?: boolean
  gridOnly?: boolean
}) {
  const { t, i18n } = useTranslation()
  const fig = useFigure(metric)
  // Reserve the real grid geometry without displaying dates or values
  // until the gateway supplies its calendar day.
  const today = report?.today ?? new Date().toISOString().slice(0, 10)
  const start = minusDays(today, 364)

  const { cells, stats } = useMemo(() => {
    const byDay = new Map<string, number>()
    for (const r of report?.days ?? []) {
      if (r.day < start) continue
      byDay.set(r.day, (byDay.get(r.day) ?? 0) + valueOf(r, metric))
    }
    const days = daysBetween(start, today)
    const cells = days.map((d) => ({ date: d, value: byDay.get(d) ?? 0 }))
    if (!showStats) return { cells, stats: null }
    let total = 0
    let streak = 0
    let run = 0
    for (const c of cells) {
      total += c.value
      run = c.value > 0 ? run + 1 : 0
      streak = Math.max(streak, run)
    }
    return {
      cells,
      stats: {
        total,
        streak,
        perDay: Math.round(total / days.length),
        perWeek: Math.round((total / days.length) * 7),
      },
    }
  }, [report, metric, start, today, showStats])

  const zh = i18n.language.startsWith("zh")
  // Date-only ISO strings parse at UTC midnight. Keep the gateway calendar day.
  const weekday = useMemo(
    () =>
      new Intl.DateTimeFormat(i18n.language, {
        weekday: "long",
        timeZone: "UTC",
      }),
    [i18n.language]
  )
  // The heatmap fills in `{{date}}` and `{{value}}` itself: passed
  // through i18next as values, they stay as written.
  const labels = useMemo(
    () => ({
      cellLabel: t("overview.cellLabel", {
        date: "{{date}}",
        value: "{{value}}",
        interpolation: { escapeValue: false },
      }),
      heatmapLabel: t("overview.heatmapLabel"),
      legendLabel: t("overview.legend"),
    }),
    [t]
  )

  // Fit the 53 weeks after the labels and padding. Narrow cards scroll
  // the heatmap to keep the cells usable.
  const [width, setWidth] = useState(0)
  const measure = useCallback((el: HTMLDivElement | null) => {
    if (!el) return
    setWidth(el.clientWidth)
    const ro = new ResizeObserver(([entry]) =>
      setWidth(Math.floor(entry.contentRect.width))
    )
    ro.observe(el)
    return () => ro.disconnect()
  }, [])
  const span = Math.max(0, width - 6 - (gridOnly ? 0 : 40))
  const block = width === 0 ? 12 : Math.max(6, Math.floor((span + 3) / 53) - 3)
  const remaining = span - 53 * block
  const gap = width === 0 ? 3 : Math.max(0, remaining / 52)

  return (
    <div className="flex flex-col gap-4" aria-busy={!report}>
      {stats && (
        <div className="flex flex-wrap gap-x-8 gap-y-3">
          <Stat
            label={t("overview.streak")}
            value={
              report ? t("overview.streakDays", { count: stats.streak }) : "—"
            }
          />
          <Separator orientation="vertical" className="h-10" />
          <Stat
            label={t("overview.perDay")}
            value={report ? fig.short(stats.perDay) : "—"}
          />
          <Separator orientation="vertical" className="h-10" />
          <Stat
            label={t("overview.perWeek")}
            value={report ? fig.short(stats.perWeek) : "—"}
          />
          <Separator orientation="vertical" className="h-10" />
          <Stat
            label={t("overview.yearTotal")}
            value={report ? fig.short(stats.total) : "—"}
          />
        </div>
      )}
      <div
        className={report ? "min-w-0" : "invisible min-w-0"}
        inert={!report}
        aria-hidden={!report}
        ref={measure}
      >
        <CalendarHeatmap
          data={cells}
          colors={{
            empty: gridOnly
              ? "color-mix(in srgb, var(--foreground) 11%, transparent)"
              : "color-mix(in srgb, var(--foreground) 14%, transparent)",
            scale: gridOnly
              ? "color-mix(in srgb, var(--color-chart-1) 85%, transparent)"
              : undefined,
          }}
          rolling
          weekStart={1}
          blockSize={block}
          blockMargin={gap}
          fontSize={11}
          locale={zh ? zhCN : enUS}
          labels={labels}
          className="w-full p-0"
        >
          <CalendarHeatmapBody
            hideYearLabels
            hideMonthLabels={gridOnly}
            hideWeekdayLabels={gridOnly}
            fit={width === 0 || remaining >= 0}
            className="py-0"
          >
            {({ activity, dayIndex, weekIndex }) => (
              <Tooltip key={activity.date}>
                <TooltipTrigger asChild>
                  <CalendarHeatmapBlock
                    activity={activity}
                    dayIndex={dayIndex}
                    weekIndex={weekIndex}
                  />
                </TooltipTrigger>
                <TooltipContent>
                  {t("overview.cellTip", {
                    date: activity.date,
                    weekday: weekday.format(Date.parse(activity.date)),
                    value: fig.full(activity.value),
                  })}
                </TooltipContent>
              </Tooltip>
            )}
          </CalendarHeatmapBody>
          {!gridOnly && (
            <CalendarHeatmapLegend
              labels={{ less: t("overview.less"), more: t("overview.more") }}
            />
          )}
        </CalendarHeatmap>
      </div>
    </div>
  )
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex flex-col gap-0.5">
      <span className="text-xs text-muted-foreground">{label}</span>
      <span className="text-base font-medium tabular-nums">{value}</span>
    </div>
  )
}
