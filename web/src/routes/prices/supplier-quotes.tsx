import { useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import type { TFunction } from "i18next"
import {
  AudioLines,
  Camera,
  ChevronDown,
  Clapperboard,
  Coins,
  Database,
  Gauge,
  GraduationCap,
  Layers,
  Search,
  Sparkles,
} from "lucide-react"

import { api } from "@/api/client"
import {
  Popover,
  PopoverContent,
  PopoverTitle,
  PopoverTrigger,
} from "@/components/ui/popover"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { VendorIcon } from "@/components/vendor-icon"
import { cn } from "@/lib/utils"
import { vendorById } from "@/lib/vendors"
import { CAPABILITIES, type PriceFilterFields } from "./filters"
import { CapabilityBadges } from "./price-row"

import { PriceDetails } from "./price-details"
import {
  cacheWriteDuration,
  comparableRateRange,
  commonScope,
  displayAmount,
  displayPublishedText,
  displayUnit,
  extraGroup,
  primaryRate,
  quoteColumn,
  quoteColumns,
  rateConditions,
  type QuoteColumn,
  type QuoteRate,
} from "./supplier-rate-display"

type Quote = {
  model: string
  release_date?: string
  source_model?: string
  capabilities?: string[]
  rates: QuoteRate[]
}
type Report = Partial<
  Record<
    string,
    {
      name: string
      status: "current" | "stale" | "unavailable"
      quotes: Quote[]
    }
  >
>
export type QuoteRow = {
  key: string
  supplier: string
  supplierName: string
  model: string
  release_date?: string
  scope: string
  sourceModel?: string
  capabilities: string[]
  rates: QuoteRate[]
}

export function supplierRows(report: Report, t: TFunction): QuoteRow[] {
  return Object.entries(report).flatMap(([supplier, entry]) =>
    (entry?.quotes ?? []).map((quote, index) => ({
      key: `${supplier}:${index}`,
      supplier,
      supplierName: entry?.name ?? supplier,
      model: quote.model,
      release_date: quote.release_date,
      capabilities: quote.capabilities ?? [],
      scope: commonScope(quote.rates, t),
      sourceModel: quote.source_model,
      rates: quote.rates,
    }))
  )
}

export function supplierFilterFields(row: QuoteRow): PriceFilterFields {
  return {
    vendor: row.supplier,
    seller: "provider",
    capabilities: row.capabilities,
    search: [row.model, row.scope, row.sourceModel ?? "", row.supplierName],
  }
}

export function supplierTokenPrice(
  row: QuoteRow,
  column: "input" | "output",
  t: TFunction,
  locale: string
) {
  const entries = columnRates(row, column).map((rate) => ({
    rate,
    condition: rateConditions(rate, row.scope, t, locale),
  }))
  const rate = primaryRate(entries, column)?.rate
  return rate &&
    "amount" in rate &&
    rate.unit === "MTok" &&
    rate.currency === "USD"
    ? Number(rate.amount) * 1_000_000
    : null
}

function columnRates(row: QuoteRow, column: QuoteColumn) {
  return row.rates.filter((rate) => quoteColumn(rate.kind) === column)
}

const extraIcons = {
  batch: Layers,
  image: Camera,
  video: Clapperboard,
  audio: AudioLines,
  search: Search,
  request: Coins,
  reasoning: Sparkles,
  training: GraduationCap,
  capacity: Gauge,
  storage: Database,
  other: Layers,
}

type RateEntry = { rate: QuoteRate; condition: string }

function QuoteAmount({
  rate,
  hasDetails = false,
}: {
  rate: QuoteRate
  hasDetails?: boolean
}) {
  const { t } = useTranslation()
  if ("text" in rate)
    return displayPublishedText(rate.text, rate.conditions.column, t)
  return (
    <span className="whitespace-nowrap tabular-nums">
      <span
        className={
          hasDetails
            ? "underline decoration-muted-foreground/60 decoration-dashed underline-offset-4"
            : undefined
        }
      >
        {displayAmount(rate.amount, rate.currency)}
      </span>
      <span className="text-xs text-muted-foreground">
        {" "}
        / {displayUnit(rate.unit, t)}
      </span>
    </span>
  )
}

function RateTable({ entries }: { entries: RateEntry[] }) {
  const { t } = useTranslation()
  return (
    <Table className="text-xs">
      <TableHeader>
        <TableRow>
          <TableHead scope="col">
            {t("prices.supplierQuotes.condition")}
          </TableHead>
          <TableHead scope="col">{t("prices.supplierQuotes.rate")}</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {entries.map(({ rate, condition }, index) => (
          <TableRow key={index}>
            <TableCell className="whitespace-normal">
              {condition || t("prices.supplierQuotes.standard")}
            </TableCell>
            <TableCell className="align-top whitespace-normal">
              <QuoteAmount rate={rate} />
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  )
}

function QuoteRates({
  column,
  rates,
  scope,
}: {
  column: QuoteColumn
  rates: QuoteRate[]
  scope: string
}) {
  const { t, i18n } = useTranslation()
  if (rates.length === 0) return null
  const entries = rates.map((rate) => ({
    rate,
    condition: rateConditions(rate, scope, t, i18n.language),
  }))
  if (column === "extras") {
    const groups = new Map<keyof typeof extraIcons, RateEntry[]>()
    for (const entry of entries) {
      const group = extraGroup(entry.rate)
      const items = groups.get(group)
      if (items) items.push(entry)
      else groups.set(group, [entry])
    }
    return (
      <div className="flex flex-wrap gap-1">
        {(Object.keys(extraIcons) as (keyof typeof extraIcons)[]).map(
          (group) => {
            const items = groups.get(group)
            return (
              items && (
                <PriceDetails
                  key={group}
                  label={t(`prices.supplierQuotes.groups.${group}`)}
                  icon={extraIcons[group]}
                  className="max-h-[min(65dvh,var(--radix-popover-content-available-height))] w-96 max-w-[calc(100vw-2rem)] overflow-auto"
                >
                  <RateTable entries={items} />
                </PriceDetails>
              )
            )
          }
        )}
      </div>
    )
  }

  const label = t(`prices.col.${column}`)
  const primary = primaryRate(entries, column)
  const details = primary
    ? [primary, ...entries.filter((entry) => entry !== primary)]
    : entries
  if (entries.length === 1 && primary && !primary.condition) {
    return <QuoteAmount rate={primary.rate} />
  }
  const hasSchedule = entries.some(
    ({ rate }) =>
      Array.isArray(rate.conditions.utc_days) ||
      rate.conditions.utc_start != null
  )
  const detailLabel = t(
    `prices.supplierQuotes.${hasSchedule ? "schedule" : "variants"}`
  )
  const cacheWriteDetails =
    column === "cacheWrite" && new Set(rates.map(cacheWriteDuration)).size > 1
  const range = primary ? undefined : comparableRateRange(rates)
  return (
    <div>
      <Popover>
        <Tooltip>
          <TooltipTrigger asChild>
            <PopoverTrigger asChild>
              <button
                type="button"
                aria-label={`${label} · ${detailLabel}`}
                className="inline-flex cursor-pointer items-center gap-1 rounded-sm text-left font-normal focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
              >
                {primary ? (
                  <>
                    <QuoteAmount
                      rate={primary.rate}
                      hasDetails={cacheWriteDetails}
                    />
                    {!cacheWriteDetails && (
                      <ChevronDown className="size-3 shrink-0" aria-hidden />
                    )}
                  </>
                ) : range ? (
                  <span className="whitespace-nowrap tabular-nums">
                    {displayAmount(String(range.min), range.currency)}
                    {range.min !== range.max &&
                      `–${displayAmount(String(range.max), range.currency)}`}
                    <span className="text-xs">
                      {" "}
                      / {displayUnit(range.unit, t)}
                    </span>
                  </span>
                ) : (
                  <span className="text-xs whitespace-nowrap">
                    {detailLabel}
                  </span>
                )}
                {!primary && (
                  <ChevronDown className="size-3 shrink-0" aria-hidden />
                )}
              </button>
            </PopoverTrigger>
          </TooltipTrigger>
          <TooltipContent
            sideOffset={4}
            className="max-h-[min(65dvh,var(--radix-tooltip-content-available-height))] max-w-[min(24rem,calc(100vw-2rem))] items-start overflow-auto bg-popover text-popover-foreground shadow-md ring-1 ring-border"
            arrowClassName="bg-popover fill-popover"
          >
            <RateTable entries={details} />
          </TooltipContent>
        </Tooltip>
        <PopoverContent
          align="start"
          aria-describedby={undefined}
          className="max-h-[min(65dvh,var(--radix-popover-content-available-height))] w-96 max-w-[calc(100vw-2rem)] overflow-auto"
        >
          <PopoverTitle>{label}</PopoverTitle>
          <RateTable entries={details} />
        </PopoverContent>
      </Popover>
      {entries.length === 1 && primary?.condition && (
        <div className="mt-0.5 max-w-40 text-xs wrap-anywhere whitespace-normal text-muted-foreground">
          {primary.condition}
        </div>
      )}
    </div>
  )
}

export function useSupplierNames() {
  return useQuery({
    queryKey: ["price-catalog-suppliers"],
    queryFn: ({ signal }) =>
      api<Record<string, string>>("/price-catalog/suppliers", { signal }),
    staleTime: 15 * 60 * 1000,
    retry: 1,
  })
}

export function useSupplierQuotes(selected: readonly string[]) {
  const suppliers = [...new Set(selected)].sort().join(",")
  return useQuery({
    queryKey: ["supplier-price-quotes", suppliers],
    queryFn: ({ signal }) =>
      api<Report>("/price-catalog/sources", { signal, query: { suppliers } }),
    enabled: suppliers !== "",
    staleTime: 15 * 60 * 1000,
    retry: 1,
  })
}

export function SupplierPriceRow({
  row,
  hasActions,
}: {
  row: QuoteRow
  hasActions: boolean
}) {
  return (
    <TableRow>
      <TableCell className="align-top">
        <div className="flex items-center gap-2">
          <VendorIcon
            name={row.supplierName}
            vendor={vendorById.get(row.supplier)}
            size="sm"
          />
          <span>{row.supplierName}</span>
        </div>
      </TableCell>
      <TableCell className="align-top">
        <div
          className="font-mono wrap-anywhere whitespace-normal"
          title={row.sourceModel}
        >
          {row.model}
        </div>
        {(row.release_date || row.scope) && (
          <div className="text-xs whitespace-normal text-muted-foreground">
            {row.release_date && (
              <time dateTime={row.release_date}>{row.release_date}</time>
            )}
            {row.release_date && row.scope && " · "}
            {row.scope}
          </div>
        )}
      </TableCell>
      <TableCell className="align-top">
        {row.capabilities.length > 0 && (
          <CapabilityBadges
            className="w-36"
            capabilities={CAPABILITIES.filter((capability) =>
              row.capabilities.includes(capability)
            )}
          />
        )}
      </TableCell>
      {quoteColumns.map((column) => (
        <TableCell
          key={column}
          className={cn(
            "align-top",
            column !== "extras" && "font-normal text-muted-foreground"
          )}
        >
          <QuoteRates
            column={column}
            scope={row.scope}
            rates={columnRates(row, column)}
          />
        </TableCell>
      ))}
      {hasActions && <TableCell />}
    </TableRow>
  )
}
