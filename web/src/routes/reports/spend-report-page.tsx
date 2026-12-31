import { useId, useState } from "react"
import { keepPreviousData, useQuery } from "@tanstack/react-query"
import { BarChart3, ChevronLeft, ChevronRight, Download } from "lucide-react"
import { useTranslation } from "react-i18next"

import { tagKeysQuery } from "@/api/accounts"
import { spendCsvUrl, type SpendParams, spendReportQuery } from "@/api/logs"
import { QueryResults } from "@/components/query-results"
import { PageHeader } from "@/components/page-header"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"
import {
  ListState,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectSeparator,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { showFrom } from "@/components/responsive"
import { percent, usd } from "@/lib/format"
import type { SpendLine } from "@/api/types"
import { cn } from "@/lib/utils"

type Where = "platform" | "portal"
type Grouping = "account" | "member" | "model" | "team" | "project"

const GROUPINGS: Record<Where, Grouping[]> = {
  platform: ["account", "model"],
  portal: ["member", "model"],
}
const ORG_GROUPINGS: Grouping[] = ["team", "project"]
const NO_ROWS: SpendLine[] = []
const MIN_MONTH = "0001-01"

function thisMonth(): string {
  const d = new Date()
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}`
}

function shiftMonth(month: string, by: number): string {
  const date = new Date(`${month}-01T00:00:00Z`)
  date.setUTCMonth(date.getUTCMonth() + by)
  return date.toISOString().slice(0, 7)
}

export function SpendReportPage({
  where,
  org,
}: {
  where: Where
  org?: number
}) {
  return <SpendReportContent key={where + ":" + org} where={where} org={org} />
}

function SpendReportContent({ where, org }: { where: Where; org?: number }) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const monthId = useId()
  const groupingId = useId()
  const [month, setMonth] = useState(thisMonth)
  const latest = thisMonth()
  const groupings = org === undefined ? GROUPINGS[where] : ORG_GROUPINGS
  const [grouping, setGrouping] = useState<string>(groupings[0])
  const tags = useQuery({
    ...tagKeysQuery,
    enabled: where === "platform" && org === undefined,
  })
  const groupName = (key: Grouping) => t(`reports.byName.${key}`)
  const params: SpendParams = grouping.startsWith("tag:")
    ? { month, by: "tag", tag: grouping.slice(4) }
    : { month, by: grouping, org }
  const report = useQuery({
    ...spendReportQuery(where, params),
    placeholderData: keepPreviousData,
  })
  const monthlyCost = report.data?.total.cost ?? 0
  const dollars = new Intl.NumberFormat(lang, {
    style: "currency",
    currency: "USD",
    currencyDisplay: "narrowSymbol",
  })
  const formatCost = (micro: number) =>
    Math.abs(micro) < 10_000
      ? usd(micro, lang)
      : dollars.format(micro / 1_000_000)
  const page = usePages(report.data?.rows ?? NO_ROWS, `spend-${where}`)
  const selectMonth = (value: string) => {
    if (
      !/^\d{4}-(0[1-9]|1[0-2])$/.test(value) ||
      value < MIN_MONTH ||
      value > latest
    )
      return
    setMonth(value)
    page.setPage(0)
  }
  const fallbackLabel =
    report.data?.by === "tag"
      ? t("reports.untagged")
      : report.data?.by === "member"
        ? t("reports.noMember")
        : report.data?.by === "project"
          ? t("reports.noProject")
          : t("reports.unknown")

  return (
    <div
      className={cn(
        "flex min-w-0 flex-col gap-5",
        org === undefined && "mx-auto w-full max-w-7xl"
      )}
    >
      {org === undefined ? (
        <PageHeader
          title={t(where === "platform" ? "nav.reports" : "nav.portalReports")}
          description={t(
            where === "platform"
              ? "reports.description"
              : "reports.descriptionPortal"
          )}
        />
      ) : (
        <p className="text-sm text-muted-foreground">
          {t("reports.orgAttribution")}
        </p>
      )}
      <section className="min-w-0 rounded-panel border bg-card">
        <div className="flex flex-wrap items-end gap-x-4 gap-y-3 border-b px-4 py-4 @2xl/main:px-6">
          <div className="flex w-full min-w-0 flex-col gap-1.5 @lg/main:w-auto">
            <label
              htmlFor={monthId}
              className="text-xs font-medium text-muted-foreground"
            >
              {t("reports.month")}
            </label>
            <div className="flex min-w-0 items-center gap-1">
              <Button
                variant="outline"
                size="icon"
                aria-label={t("reports.previousMonth")}
                disabled={month <= MIN_MONTH}
                onClick={() => selectMonth(shiftMonth(month, -1))}
              >
                <ChevronLeft />
              </Button>
              <Input
                id={monthId}
                type="month"
                className="w-44 min-w-0 bg-background text-sm tabular-nums"
                value={month}
                min={MIN_MONTH}
                max={latest}
                onChange={(e) => selectMonth(e.target.value)}
              />
              <Button
                variant="outline"
                size="icon"
                aria-label={t("reports.nextMonth")}
                disabled={month >= latest}
                onClick={() => selectMonth(shiftMonth(month, 1))}
              >
                <ChevronRight />
              </Button>
            </div>
          </div>
          <div className="flex min-w-0 flex-1 flex-col gap-1.5 @lg/main:flex-none">
            <label
              htmlFor={groupingId}
              className="text-xs font-medium text-muted-foreground"
            >
              {t("reports.by")}
            </label>
            <Select
              value={grouping}
              onValueChange={(value) => {
                setGrouping(value)
                page.setPage(0)
              }}
            >
              <SelectTrigger
                id={groupingId}
                className="w-full bg-background @lg/main:w-40"
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  {groupings.map((g) => (
                    <SelectItem key={g} value={g}>
                      {groupName(g)}
                    </SelectItem>
                  ))}
                </SelectGroup>
                {org === undefined && (tags.data ?? []).length > 0 && (
                  <>
                    <SelectSeparator />
                    <SelectGroup>
                      <SelectLabel>{t("reports.byTag")}</SelectLabel>
                      {(tags.data ?? []).map((k) => (
                        <SelectItem key={k.key} value={`tag:${k.key}`}>
                          {k.key}
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  </>
                )}
              </SelectContent>
            </Select>
          </div>
          <Button asChild variant="outline" className="ml-auto">
            <a href={spendCsvUrl(where, params)} download>
              <Download data-icon="inline-start" />
              {t("reports.csv")}
            </a>
          </Button>
        </div>
        {report.error ? (
          <div className="p-4 @2xl/main:p-6">
            <QueryError error={report.error} retry={report.refetch} />
          </div>
        ) : (
          <QueryResults pending={report.isPlaceholderData}>
            <dl className="grid grid-cols-2 gap-x-3 gap-y-3 px-4 py-4 @min-[21rem]/main:grid-cols-3 @2xl/main:px-6">
              {[
                [
                  t("reports.totalSpend"),
                  report.data ? formatCost(monthlyCost) : "—",
                ],
                [
                  t("reports.requests"),
                  report.data?.total.requests.toLocaleString(lang) ?? "—",
                ],
                [
                  t("reports.tokens"),
                  report.data
                    ? (
                        report.data.total.input_tokens +
                        report.data.total.output_tokens
                      ).toLocaleString(lang)
                    : "—",
                ],
              ].map(([label, value]) => (
                <div key={label} className="flex min-w-0 flex-col gap-1">
                  <dt className="text-xs font-medium text-muted-foreground">
                    {label}
                  </dt>
                  <dd className="text-base font-semibold tracking-tight wrap-anywhere tabular-nums @lg/main:text-lg">
                    {value}
                  </dd>
                </div>
              ))}
            </dl>
            {!report.data || report.data.rows.length === 0 ? (
              <ListState
                loading={!report.data}
                className="rounded-none border-0 border-t"
              >
                <EmptyHeader>
                  <EmptyMedia variant="icon">
                    <BarChart3 />
                  </EmptyMedia>
                  <EmptyTitle>{t("reports.emptyTitle")}</EmptyTitle>
                  <EmptyDescription>
                    {t("reports.emptyDescription", {
                      month: report.data?.month ?? month,
                    })}
                  </EmptyDescription>
                </EmptyHeader>
              </ListState>
            ) : (
              <>
                <div className="border-t">
                  <Table className="table-fixed">
                    <TableHeader>
                      <TableRow>
                        <TableHead
                          scope="col"
                          className="w-[37%] pl-4 @2xl/main:pl-6"
                        >
                          <span
                            className="block truncate"
                            title={report.data.tag ?? undefined}
                          >
                            {report.data.by === "tag"
                              ? report.data.tag
                              : groupName(report.data.by as Grouping)}
                          </span>
                        </TableHead>
                        <TableHead scope="col" className="text-right">
                          {t("reports.cost")}
                        </TableHead>
                        <TableHead
                          scope="col"
                          className="w-[27%] pr-4 text-right whitespace-normal @2xl/main:w-[22%] @2xl/main:pr-2"
                        >
                          {t("reports.share")}
                        </TableHead>
                        <TableHead
                          scope="col"
                          className={cn("text-right", showFrom("sm"))}
                        >
                          {t("reports.requests")}
                        </TableHead>
                        <TableHead
                          scope="col"
                          className={cn(
                            "pr-4 text-right @2xl/main:pr-6",
                            showFrom("md")
                          )}
                        >
                          {t("reports.tokens")}
                        </TableHead>
                      </TableRow>
                    </TableHeader>
                    <TableBody>
                      {page.rows.map((row) => {
                        const name = row.label ?? fallbackLabel
                        const share =
                          monthlyCost > 0
                            ? Math.min(
                                100,
                                Math.max(0, (row.cost / monthlyCost) * 100)
                              )
                            : 0
                        return (
                          <TableRow key={row.id ?? row.label ?? "none"}>
                            <TableCell
                              className={cn(
                                "py-3 pl-4 text-wrap wrap-anywhere @2xl/main:pl-6",
                                row.label === null
                                  ? "text-muted-foreground"
                                  : "font-medium"
                              )}
                            >
                              {name}
                            </TableCell>
                            <TableCell className="text-right font-medium tabular-nums">
                              {formatCost(row.cost)}
                            </TableCell>
                            <TableCell className="pr-4 text-right @2xl/main:pr-2">
                              <div className="flex items-center justify-end gap-2.5">
                                <div
                                  aria-hidden="true"
                                  className="hidden h-1.5 max-w-24 flex-1 overflow-hidden rounded-full bg-muted @2xl/main:block"
                                >
                                  <div
                                    className="h-full rounded-full bg-primary/70"
                                    style={{ width: `${share}%` }}
                                  />
                                </div>
                                <span className="w-11 shrink-0 text-xs text-muted-foreground tabular-nums">
                                  {percent(row.cost, monthlyCost)}
                                </span>
                              </div>
                            </TableCell>
                            <TableCell
                              className={cn(
                                "text-right tabular-nums",
                                showFrom("sm")
                              )}
                            >
                              {row.requests.toLocaleString(lang)}
                            </TableCell>
                            <TableCell
                              className={cn(
                                "pr-4 text-right text-muted-foreground tabular-nums @2xl/main:pr-6",
                                showFrom("md")
                              )}
                            >
                              {(
                                row.input_tokens + row.output_tokens
                              ).toLocaleString(lang)}
                            </TableCell>
                          </TableRow>
                        )
                      })}
                    </TableBody>
                  </Table>
                </div>
                <Pager pages={page} className="px-4 py-3 @2xl/main:px-6" />
              </>
            )}
          </QueryResults>
        )}
      </section>
    </div>
  )
}
