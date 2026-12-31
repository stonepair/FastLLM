import { useMemo, useState } from "react"
import { keepPreviousData, useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import {
  Rectangle,
  type BarShapeProps,
  Area,
  Bar,
  CartesianGrid,
  ComposedChart,
  XAxis,
  YAxis,
} from "recharts"
import { Download } from "lucide-react"
import type { ApiKey } from "@/api/types"
import { usageBucketsQuery } from "@/api/prices"
import { projectsQuery } from "@/api/projects"
import {
  modelBreakdown,
  spendSeries,
  usageTotals,
  type SummaryMetric,
  usageCsv,
  usageLabels,
  usageSeries,
} from "@/lib/usage-series"
import { VendorIcon } from "./vendor-icon"
import { vendorOfModel } from "@/lib/vendors"
import { usd } from "@/lib/format"
import {
  previousWindow,
  usageWindow,
  type UsagePeriod,
} from "@/lib/usage-period"
import { UsageDateFilter, UsageFilter } from "./usage-filters"
import { QueryError } from "./query-error"
import { Button } from "./ui/button"
import { Spinner } from "./ui/spinner"
import { LoadingBlock } from "./ui/empty"
import { QueryResults } from "./query-results"
import { ChartContainer, ChartTooltip } from "./ui/chart"
const panel = "min-w-0 rounded-summary bg-muted/80 p-4 @2xl:p-5"
const colors = [
  "#fb893b",
  "#f8bc50",
  "#e66a57",
  "#aa77db",
  "#518ce7",
  "var(--chart-other)",
]
const hour = (i: number) => String(i).padStart(2, "0") + ":00"

type Line = { key: string; label: string; color: string }
function Plot({
  data,
  lines,
  kind,
}: {
  data: { label: string }[]
  lines: Line[]
  kind: "cost" | "requests" | "tokens" | "summary"
}) {
  const { i18n } = useTranslation()
  const lang = i18n.language
  const compact = new Intl.NumberFormat(lang, {
    notation: "compact",
    maximumFractionDigits: 1,
  })
  const format = (v: number) =>
    kind === "cost" ? usd(v, lang) : v.toLocaleString(lang)
  const area = kind === "requests"
  return (
    <ChartContainer
      config={{}}
      className="mt-5 aspect-auto h-56 w-full @2xl:h-64 [&_.recharts-cartesian-axis-tick-value]:fill-muted-foreground"
    >
      <ComposedChart
        data={data}
        margin={{ left: 0, right: 10, top: 8, bottom: 0 }}
        barCategoryGap="14%"
        accessibilityLayer
      >
        <CartesianGrid
          vertical={false}
          horizontal={({ x1, x2, y1, y2, offset }) => (
            <line
              x1={x1}
              x2={x2}
              y1={y1}
              y2={y2}
              stroke="var(--muted-foreground)"
              strokeOpacity={
                Math.abs(y1 - offset.top - offset.height) < 0.5 ? 0.28 : 0.16
              }
            />
          )}
        />
        <XAxis
          dataKey="label"
          axisLine={false}
          tickLine={false}
          tickMargin={9}
          minTickGap={65}
          interval="preserveStartEnd"
          tickFormatter={(v: string) =>
            v.includes(":") ? v : v.slice(5).replace("-", "/")
          }
        />
        <YAxis
          axisLine={false}
          tickLine={false}
          width="auto"
          tickCount={3}
          allowDecimals={false}
          tickMargin={10}
          tickFormatter={(v: number) =>
            kind === "cost" ? usd(v, lang) : compact.format(v)
          }
        />
        <ChartTooltip
          cursor={{
            stroke: "var(--muted-foreground)",
            strokeDasharray: "4 4",
            fill: "transparent",
          }}
          content={({ active, payload }) => {
            const row = payload?.[0]?.payload
            if (!active || !row) return null
            const label: string = row.label
            const sum = lines.reduce((n, l) => n + row[l.key], 0)
            return (
              <div className="grid max-w-[min(76vw,20rem)] gap-1.5 rounded-2xl border bg-popover px-4 py-3 text-xs text-popover-foreground tabular-nums shadow-lg">
                <div className="flex justify-between gap-5 text-sm font-medium">
                  <span>
                    {label.includes(":")
                      ? label + "–" + hour(Number(label.slice(0, 2)) + 1)
                      : label}
                  </span>
                  {format(sum)}
                </div>
                {!area &&
                  lines.map((l) => (
                    <div key={l.key} className="flex items-center gap-2">
                      <span
                        className="size-2.5 shrink-0 rounded-xs"
                        style={{ background: l.color }}
                      />
                      <span className="mr-auto truncate text-muted-foreground">
                        {l.label}
                      </span>
                      {format(row[l.key])}
                    </div>
                  ))}
              </div>
            )
          }}
        />
        {area ? (
          <Area
            type="monotone"
            dataKey="requests"
            stroke="var(--chart-1)"
            fill="var(--chart-1)"
            fillOpacity={0.27}
            strokeWidth={1.6}
            dot={false}
            isAnimationActive={false}
          />
        ) : (
          lines.map((l, i) => (
            <Bar
              key={l.key}
              stackId="usage"
              dataKey={l.key}
              fill={l.color}
              shape={({ x, y, width, height, payload }: BarShapeProps) => {
                // Round the last non-empty segment and keep tiny totals visible.
                const top = !lines
                  .slice(i + 1)
                  .some((next) => payload[next.key] > 0)
                const single =
                  top &&
                  !lines.slice(0, i).some((prev) => payload[prev.key] > 0)
                const h = single && height > 0 ? Math.max(height, 4) : height
                return (
                  <Rectangle
                    x={x}
                    y={y + height - h}
                    width={width}
                    height={h}
                    fill={l.color}
                    radius={top ? [4, 4, 0, 0] : 0}
                  />
                )
              }}
              isAnimationActive={false}
            />
          ))
        )}
      </ComposedChart>
    </ChartContainer>
  )
}

function UsageSummary({
  series,
  metric,
  onChange,
  comparison,
  loading,
}: {
  loading: boolean
  series: ReturnType<typeof usageSeries>
  metric: SummaryMetric
  onChange: (metric: SummaryMetric) => void
  comparison: React.ReactNode
}) {
  const { t, i18n } = useTranslation()
  const { data, groups } = useMemo(
    () => modelBreakdown(series, metric),
    [series, metric]
  )
  const total = series.total[metric]
  const percent = new Intl.NumberFormat(i18n.language, {
    style: "percent",
    maximumFractionDigits: 1,
  })
  const lines = groups.map(({ name }, i) => ({
    key: "s" + i,
    label: name === null ? t("overview.other") : name || t("overview.noModel"),
    color:
      name === null
        ? "var(--chart-other)"
        : `var(--chart-${[1, 2, 7, 6, 3][i]})`,
  }))
  return (
    <section className={panel}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-sm font-medium">{t("overview.summary")}</h2>
        <div className="flex rounded-full bg-foreground/5 p-0.5">
          {(["requests", "tokens"] as const).map((id) => (
            <button
              key={id}
              aria-pressed={metric === id}
              onClick={() => onChange(id)}
              className="cursor-pointer rounded-full px-3 py-1 text-xs aria-pressed:bg-card aria-pressed:font-medium aria-pressed:shadow-sm"
            >
              {id === "requests" ? t("dashboard.requests") : "Tokens"}
            </button>
          ))}
        </div>
      </div>
      <div className="mt-3 grid gap-5 @3xl:grid-cols-[minmax(0,7fr)_minmax(13rem,3fr)]">
        <div className="min-w-0">
          <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1 tabular-nums">
            <span className="text-2xl font-semibold tracking-tight">
              {loading ? "—" : total.toLocaleString(i18n.language)}
            </span>
            {comparison}
          </div>
          {loading ? (
            <LoadingBlock className="mt-5 h-56 @2xl:h-64" />
          ) : total > 0 ? (
            <Plot data={data} kind="summary" lines={lines} />
          ) : (
            <p className="mt-5 flex h-56 items-center justify-center text-center text-sm text-muted-foreground @2xl:h-64">
              {t("dashboard.noMetric")}
            </p>
          )}
        </div>
        {total > 0 && (
          <div className="min-w-0 border-t pt-4 @3xl:border-t-0 @3xl:border-l @3xl:pt-0 @3xl:pl-5">
            <h3 className="text-sm font-medium">{t("dashboard.ranking")}</h3>
            <ol className="mt-4 grid gap-3">
              {groups.map(({ name, value }, i) => {
                const line = lines[i]
                const share = value / total
                return (
                  <li key={line.key} className="grid min-w-0 gap-1.5">
                    <div className="flex items-center gap-2 text-xs">
                      {name && (
                        <VendorIcon
                          name={name}
                          vendor={vendorOfModel(name)}
                          size="xs"
                        />
                      )}
                      <span className="truncate" title={line.label}>
                        {line.label}
                      </span>
                      <span
                        className="ml-auto shrink-0 tabular-nums"
                        title={value.toLocaleString(i18n.language)}
                      >
                        {share < 0.0005 ? "<0.1%" : percent.format(share)}
                      </span>
                    </div>
                    <div className="h-1.5 overflow-hidden rounded-full bg-foreground/5">
                      <div
                        className="h-full min-w-px rounded-full"
                        style={{
                          width: share * 100 + "%",
                          backgroundColor: line.color,
                        }}
                      />
                    </div>
                  </li>
                )
              })}
            </ol>
          </div>
        )}
      </div>
    </section>
  )
}

export function DashboardUsage({
  today: gatewayDay,
  keys,
}: {
  today?: string
  keys: ApiKey[]
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const [period, setPeriod] = useState<UsagePeriod>(30)
  const [project, setProject] = useState("all")
  const [key, setKey] = useState("all")
  const [by, setBy] = useState<"model" | "key">("model")
  const [selection, setSelection] = useState<{ scope: string; model: string }>()
  const projects = useQuery(projectsQuery("platform"))
  // Render the date controls immediately, but only query the gateway's day.
  const today = gatewayDay ?? new Date().toISOString().slice(0, 10)
  const { from, to } = usageWindow(today, period)
  const [metric, setMetric] = useState<SummaryMetric>("requests")
  const filters = {
    project: project === "all" ? undefined : Number(project),
    api_key: key === "all" ? undefined : Number(key),
  }
  // Only the spend chart and CSV depend on the key breakdown.
  const windowFilters = { from, to, ...filters }
  const query = useQuery({
    ...usageBucketsQuery({ ...windowFilters, by: "model" }),
    enabled: !!gatewayDay,
    placeholderData: keepPreviousData,
  })
  const keyQuery = useQuery({
    ...usageBucketsQuery({ ...windowFilters, by: "key" }),
    enabled: !!gatewayDay && by === "key",
    placeholderData: by === "key" ? keepPreviousData : undefined,
  })
  const exportRows =
    !gatewayDay ||
    query.isPlaceholderData ||
    (by === "key" && keyQuery.isPlaceholderData)
      ? undefined
      : by === "key"
        ? keyQuery.data?.rows
        : query.data?.rows
  const previous = previousWindow(from, to)
  const prior = useQuery({
    ...usageBucketsQuery({ ...previous, by: "model", ...filters }),
    enabled: !!gatewayDay,
    select: (data) => usageTotals(data.rows),
  })
  const shownFrom = query.data?.from ?? from
  const shownTo = query.data?.to ?? to
  const labels = useMemo(
    () => usageLabels(shownFrom, shownTo),
    [shownFrom, shownTo]
  )
  const series = useMemo(
    () => usageSeries(query.data?.rows ?? [], labels, "model"),
    [query.data, labels]
  )
  const { total, models } = series
  const keyData = by === "key" ? keyQuery.data : undefined
  const keySpend = useMemo(
    () =>
      keyData &&
      spendSeries(keyData.rows, usageLabels(keyData.from, keyData.to), "key"),
    [keyData]
  )
  const { groups, costs, other } = keySpend ?? series
  const loadingKeys =
    by === "key" && (keyQuery.isPending || keyQuery.isPlaceholderData)
  const baseline = prior.data?.[metric]
  const change = baseline
    ? new Intl.NumberFormat(lang, {
        style: "percent",
        signDisplay: "exceptZero",
        maximumFractionDigits: 1,
      }).format((total[metric] - baseline) / baseline)
    : null
  const scope = [from, to, project, key].join("/")
  const available = models.filter(([name]) => name !== "")
  const selected =
    (selection?.scope === scope
      ? available.find(([name]) => name === selection.model)
      : undefined) ?? available[0]
  const keyNames = new Map(
    keys.map((k) => [String(k.id), k.name + " #" + k.id])
  )
  const spendLines: Line[] = groups.map((g, i) => ({
    key: "s" + i,
    color: colors[i],
    label: !keySpend
      ? g || t("overview.noModel")
      : g === null
        ? t("dashboard.noKey")
        : (keyNames.get(g) ?? "#" + g),
  }))
  if (other)
    spendLines.push({ key: "s5", label: t("overview.other"), color: colors[5] })
  const tokenLines = [
    { key: "output", label: t("dashboard.output"), color: "#1074f6" },
    { key: "input", label: t("dashboard.input"), color: "#62b3ff" },
    { key: "cached", label: t("dashboard.cached"), color: "#99dafa" },
  ]
  const download = () => {
    const csv = usageCsv(exportRows ?? [], labels, from)
    const link = document.createElement("a")
    link.href = URL.createObjectURL(
      new Blob(["\uFEFF", csv], { type: "text/csv;charset=utf-8" })
    )
    link.download = `usage-${from}-${to}.csv`
    link.click()
    setTimeout(() => URL.revokeObjectURL(link.href), 1000)
  }
  return (
    <div
      className="@container flex min-w-0 flex-col gap-5"
      inert={!gatewayDay}
      aria-busy={query.isFetching || !gatewayDay}
    >
      <div className="flex flex-wrap items-center gap-2.5 @max-xl:[&>*:first-child]:order-first">
        <UsageDateFilter today={today} value={period} onChange={setPeriod} />
        <UsageFilter
          label={t("dashboard.project")}
          placeholder={t("dashboard.searchProject")}
          value={project}
          all
          onChange={(v) => {
            setProject(v)
            setKey("all")
          }}
          options={(projects.data ?? []).map((p) => ({
            id: String(p.id),
            name: p.name,
            detail: p.org_name,
          }))}
        />
        <UsageFilter
          label="API Key"
          placeholder={t("dashboard.searchKey")}
          value={key}
          all
          onChange={setKey}
          options={keys
            .filter(
              (k) => project === "all" || k.project_id === Number(project)
            )
            .map((k) => ({ id: String(k.id), name: k.name, detail: k.hint }))}
        />
        <Button
          disabled={period === 30 && project === "all" && key === "all"}
          variant="link"
          className="px-1 text-foreground underline underline-offset-4 disabled:invisible"
          onClick={() => {
            setPeriod(30)
            setProject("all")
            setKey("all")
          }}
        >
          {t("dashboard.reset")}
        </Button>
        <Button
          className="ml-auto h-9 rounded-full bg-foreground px-4 text-background hover:bg-foreground/85 @max-xl:order-first"
          onClick={download}
          disabled={!exportRows?.length}
        >
          <Download />
          {t("dashboard.export")}
        </Button>
      </div>
      {projects.error && (
        <QueryError error={projects.error} retry={projects.refetch} />
      )}
      {query.error ? (
        <QueryError error={query.error} retry={query.refetch} />
      ) : (
        <QueryResults
          pending={query.isPlaceholderData}
          className="flex min-w-0 flex-col gap-5"
        >
          <div className="grid gap-3 @2xl:grid-cols-3">
            {[
              [t("dashboard.cost"), usd(total.cost, lang), "USD"],
              [t("dashboard.requests"), total.requests.toLocaleString(lang)],
              ["Tokens", total.tokens.toLocaleString(lang)],
            ].map(([title, value, unit]) => (
              <div className={panel} key={title}>
                <div className="text-sm">{title}</div>
                <div className="mt-3 text-2xl font-semibold tracking-tight wrap-anywhere tabular-nums @4xl:text-3xl">
                  {query.isPending ? "—" : value}{" "}
                  <span className="text-sm font-normal tracking-normal text-muted-foreground">
                    {unit}
                  </span>
                </div>
              </div>
            ))}
          </div>
          <section className={panel}>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-sm font-medium">
                {t("dashboard.cost")} (USD){" "}
                <span className="ml-2 font-normal text-muted-foreground">
                  {query.isPending ? "—" : usd(total.cost, lang)}
                </span>
              </h2>
              <div className="flex rounded-full bg-foreground/5 p-0.5">
                {(["model", "key"] as const).map((id) => (
                  <button
                    key={id}
                    aria-pressed={by === id}
                    onClick={() => setBy(id)}
                    className="cursor-pointer rounded-full px-3 py-1 text-xs aria-pressed:bg-card aria-pressed:font-medium aria-pressed:shadow-sm"
                  >
                    {id === "key" ? "API Key" : t("dashboard.model")}
                  </button>
                ))}
              </div>
            </div>
            {query.isPending ? (
              <LoadingBlock className="mt-5 h-56 @2xl:h-64" />
            ) : by === "key" && keyQuery.error && !keySpend ? (
              <div className="mt-5 h-56 @2xl:h-64">
                <QueryError error={keyQuery.error} retry={keyQuery.refetch} />
              </div>
            ) : models.length ? (
              <div className="relative flow-root" aria-busy={loadingKeys}>
                <Plot data={costs} kind="cost" lines={spendLines} />
                {loadingKeys && (
                  <div className="absolute inset-0 flex items-center justify-center">
                    <Spinner className="size-6 rounded-full bg-background p-1 shadow-sm" />
                  </div>
                )}
              </div>
            ) : (
              <p className="mt-5 flex h-56 items-center justify-center text-center text-sm text-muted-foreground @2xl:h-64">
                {t("overview.noUsage")}
              </p>
            )}
          </section>
          <UsageSummary
            loading={query.isPending}
            series={series}
            metric={metric}
            onChange={setMetric}
            comparison={
              prior.isPending || query.isPending || query.isPlaceholderData ? (
                <span className="text-xs text-muted-foreground">—</span>
              ) : prior.error ? (
                <button
                  className="text-xs text-muted-foreground underline"
                  onClick={() => void prior.refetch()}
                >
                  {t("dashboard.retryPrior")}
                </button>
              ) : (
                <span
                  className="text-xs text-muted-foreground"
                  title={previous.from + " – " + previous.to}
                >
                  {change === null
                    ? t("overview.noPrior")
                    : t("overview.vsPrior", { change })}
                </span>
              )
            }
          />
          {selected && (
            <section className="mt-2">
              <div className="mb-3">
                <UsageFilter
                  label={t("dashboard.model")}
                  placeholder={t("dashboard.searchModel")}
                  value={selected[0]}
                  onChange={(model) => setSelection({ scope, model })}
                  options={available.map(([name, data]) => ({
                    id: name,
                    name,
                    icon: (
                      <VendorIcon
                        name={name}
                        vendor={vendorOfModel(name)}
                        size="sm"
                      />
                    ),
                    detail: data.requests.toLocaleString(lang),
                  }))}
                />
              </div>
              <div className="grid gap-3 @2xl:grid-cols-2">
                <div className={panel}>
                  <h3 className="text-sm font-medium">
                    {t("dashboard.requests")}{" "}
                    <span className="ml-1 font-normal text-muted-foreground">
                      {selected[1].requests.toLocaleString(lang)}
                    </span>
                  </h3>
                  <Plot
                    kind="requests"
                    lines={[
                      {
                        key: "requests",
                        label: t("dashboard.requests"),
                        color: "var(--chart-1)",
                      },
                    ]}
                    data={selected[1].points}
                  />
                </div>
                <div className={panel}>
                  <h3 className="text-sm font-medium">
                    Tokens{" "}
                    <span className="ml-1 font-normal text-muted-foreground">
                      {selected[1].tokens.toLocaleString(lang)}
                    </span>
                  </h3>
                  <Plot
                    kind="tokens"
                    lines={tokenLines}
                    data={selected[1].points}
                  />
                </div>
              </div>
            </section>
          )}
        </QueryResults>
      )}
    </div>
  )
}
