import { useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import type { TFunction } from "i18next"
import {
  AudioLines,
  Camera,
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
import type { SupplierModelQuote } from "@/api/types"
import { keys } from "@/api/keys"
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
import { VendorIcon } from "@/components/vendor-icon"
import { cn } from "@/lib/utils"
import { isDashscopeVendor, vendorById, vendorOfModel } from "@/lib/vendors"
import { CAPABILITIES, type PriceFilterFields } from "./filters"
import { CapabilityBadges, contextSize } from "./price-row"

import { PriceDetails } from "./price-details"
import {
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

type Quote = Omit<SupplierModelQuote, "capabilities"> & {
  capabilities?: string[]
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
  contextTokens?: number
  capabilities: string[]
  rates: QuoteRate[]
}

export function supplierRows(report: Report, t: TFunction): QuoteRow[] {
  return Object.entries(report).flatMap(([supplier, entry]) =>
    (entry?.quotes ?? []).map((quote, index) =>
      supplierRow(
        quote,
        supplier,
        entry?.name ?? supplier,
        `${supplier}:${index}`,
        t
      )
    )
  )
}

export function supplierRow(
  quote: Quote,
  supplier: string,
  supplierName: string,
  key: string,
  t: TFunction
): QuoteRow {
  return {
    key,
    supplier,
    supplierName,
    model: quote.model,
    release_date: quote.release_date,
    capabilities: quote.capabilities ?? [],
    scope: commonScope(quote.rates, t),
    sourceModel: quote.source_model,
    contextTokens: quote.context_tokens,
    rates: quote.rates,
  }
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
  locale: string,
  currency: "USD" | "CNY" = "USD"
) {
  const entries = columnRates(row, column).map((rate) => ({
    rate,
    condition: rateConditions(rate, row.scope, t, locale),
  }))
  const rate = primaryRate(entries, column)?.rate
  return rate &&
    "amount" in rate &&
    rate.unit === "MTok" &&
    rate.currency === currency
    ? Number(rate.amount) * 1_000_000
    : null
}

export function columnRates(row: QuoteRow, column: QuoteColumn) {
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
  const numeric = "amount" in rate
  const amount = numeric
    ? displayAmount(rate.amount, rate.currency)
    : displayPublishedText(rate.text, rate.conditions.column, t)
  return (
    <span className="whitespace-nowrap tabular-nums">
      <span
        className={
          hasDetails
            ? "underline decoration-muted-foreground/60 decoration-dashed underline-offset-4"
            : undefined
        }
      >
        {amount}
      </span>
      {numeric && (
        <span className="text-xs text-muted-foreground">
          {" "}
          / {displayUnit(rate.unit, t)}
        </span>
      )}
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

export function QuoteRates({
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
  if (!primary) return null
  const details = [primary, ...entries.filter((entry) => entry !== primary)]
  if (entries.length === 1 && !primary.condition) {
    return (
      <span className="text-muted-foreground">
        <QuoteAmount rate={primary.rate} />
      </span>
    )
  }
  const hasSchedule = entries.some(
    ({ rate }) =>
      Array.isArray(rate.conditions.utc_days) ||
      rate.conditions.utc_start != null
  )
  const detailLabel = t(
    `prices.supplierQuotes.${hasSchedule ? "schedule" : "variants"}`
  )
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          className="cursor-pointer rounded-sm text-left font-normal text-muted-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          onClick={(event) => event.stopPropagation()}
        >
          <QuoteAmount rate={primary.rate} hasDetails />
          <span className="sr-only">
            {label} · {detailLabel}
          </span>
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        aria-describedby={undefined}
        className="max-h-[min(65dvh,var(--radix-popover-content-available-height))] w-96 max-w-[calc(100vw-2rem)] overflow-auto"
        onClick={(event) => event.stopPropagation()}
      >
        <PopoverTitle>{label}</PopoverTitle>
        <RateTable entries={details} />
      </PopoverContent>
    </Popover>
  )
}

export function useSupplierNames() {
  return useQuery({
    queryKey: [...keys.priceSources, "names"],
    queryFn: ({ signal }) =>
      api<Record<string, string>>("/price-catalog/suppliers", { signal }),
    staleTime: 15 * 60 * 1000,
    retry: 1,
  })
}

export function useSupplierQuotes(selected: readonly string[]) {
  const suppliers = [...new Set(selected)].sort().join(",")
  return useQuery({
    queryKey: [...keys.priceSources, "quotes", suppliers],
    queryFn: ({ signal }) =>
      api<Report>("/price-catalog/sources", { signal, query: { suppliers } }),
    enabled: suppliers !== "",
    staleTime: 15 * 60 * 1000,
    retry: 1,
  })
}

export function SupplierModelMeta({ quote }: { quote: QuoteRow }) {
  const { t } = useTranslation()
  if (!quote.release_date && !quote.contextTokens) return null
  return (
    <div className="text-xs whitespace-normal text-muted-foreground tabular-nums">
      {quote.release_date && (
        <time dateTime={quote.release_date}>{quote.release_date}</time>
      )}
      {quote.release_date && quote.contextTokens ? " · " : null}
      {quote.contextTokens
        ? t("prices.context", { size: contextSize(quote.contextTokens) })
        : null}
    </div>
  )
}

export function SupplierPriceRow({
  row,
  hasActions,
}: {
  row: QuoteRow
  hasActions: boolean
}) {
  const maker = isDashscopeVendor(row.supplier)
    ? vendorOfModel(row.model)
    : undefined
  return (
    <TableRow>
      <TableCell className="align-top">
        <div className="flex items-center gap-2">
          <VendorIcon
            name={row.supplierName}
            vendor={vendorById.get(row.supplier)}
            size="sm"
          />
          <div className="flex flex-col">
            <span>{row.supplierName}</span>
            {row.scope && (
              <span className="text-xs whitespace-normal text-muted-foreground">
                {row.scope}
              </span>
            )}
          </div>
        </div>
      </TableCell>
      <TableCell className="align-top">
        <div
          className="flex items-center gap-1 font-mono wrap-anywhere whitespace-normal"
          title={row.sourceModel}
        >
          {maker && <VendorIcon name={maker.name} vendor={maker} size="sm" />}
          <span>{row.model}</span>
        </div>
        <SupplierModelMeta quote={row} />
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
