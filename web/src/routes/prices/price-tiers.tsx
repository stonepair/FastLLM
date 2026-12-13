/**
 * A model's tiered prices as one grid: the standard row, its long-context
 * bands ("above 200k tokens"), then each service tier (flex, priority,
 * ultrafast) with its own bands. Opened from the price list's "tiers"
 * badge, so the list stays one line per model.
 */

import { Layers } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { ModelPrice, ModelPriceTier } from "@/api/types"
import { Badge } from "@/components/ui/badge"
import {
  Popover,
  PopoverContent,
  PopoverDescription,
  PopoverHeader,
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
import { usd } from "@/lib/format"
import { cn } from "@/lib/utils"

/** One row of token prices. */
type Prices = Pick<
  ModelPriceTier,
  "input" | "output" | "cache_read" | "cache_write" | "cache_write_long"
>

type Row = {
  /** Service tier; `null` for standard. */
  tier: string | null
  /** Input above which the row applies; `null` for the base row. */
  above: number | null
  prices: Prices
}

/** Every row of `p`, standard first, each tier's bands after its base. */
function rows(p: ModelPrice): Row[] {
  const out: Row[] = [{ tier: null, above: null, prices: p }]
  for (const b of p.tiers ?? [])
    out.push({ tier: null, above: b.above_tokens, prices: b })
  for (const s of p.service_tiers ?? []) {
    out.push({ tier: s.tier, above: null, prices: s })
    for (const b of s.tiers ?? [])
      out.push({ tier: s.tier, above: b.above_tokens, prices: b })
  }
  return out
}

/** Whether `p` has anything beyond its standard row. */
export function hasTiers(p: ModelPrice): boolean {
  return (p.tiers?.length ?? 0) > 0 || (p.service_tiers?.length ?? 0) > 0
}

/** `200k`, `1M` */
function tokens(n: number): string {
  if (n >= 1_000_000 && n % 1_000_000 === 0) return `${n / 1_000_000}M`
  if (n >= 1000 && n % 1000 === 0) return `${n / 1000}k`
  return n.toLocaleString()
}

/**
 * The badge in the price list ("2 long-context tiers · Priority"), and the
 * grid it opens.
 */
export function PriceTiers({ price: p }: { price: ModelPrice }) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const long = p.tiers?.length ?? 0
  const service = (p.service_tiers ?? []).map((s) =>
    t(`prices.tier.${s.tier as "flex"}`)
  )
  const summary = [
    long > 0 && t("prices.extra.longContext", { count: long }),
    ...service,
  ]
    .filter(Boolean)
    .join(" · ")

  const all = rows(p)
  const showLong = all.some((r) => r.prices.cache_write_long != null)
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          onClick={(e) => e.stopPropagation()}
          className="rounded-md focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
        >
          <Badge
            variant="secondary"
            className="cursor-pointer gap-1 font-normal hover:bg-secondary/80"
          >
            <Layers />
            {summary}
          </Badge>
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        className="w-auto max-w-[min(42rem,calc(100vw-2rem))] gap-3"
        onClick={(e) => e.stopPropagation()}
      >
        <PopoverHeader>
          <PopoverTitle className="font-mono text-sm">{p.model}</PopoverTitle>
          <PopoverDescription className="text-xs">
            {t("prices.tiers.description")}
          </PopoverDescription>
        </PopoverHeader>
        <div className="rounded-md border bg-card">
          <Table className="text-xs">
            <TableHeader>
              <TableRow>
                <TableHead>{t("prices.tiers.tier")}</TableHead>
                <TableHead>{t("prices.tiers.context")}</TableHead>
                <TableHead className="text-right">
                  {t("prices.col.input")}
                </TableHead>
                <TableHead className="text-right">
                  {t("prices.col.output")}
                </TableHead>
                <TableHead className="text-right">
                  {t("prices.col.cacheRead")}
                </TableHead>
                <TableHead className="text-right">
                  {t("prices.col.cacheWrite")}
                </TableHead>
                {showLong && (
                  <TableHead className="text-right">
                    {t("prices.form.cacheWriteLong")}
                  </TableHead>
                )}
              </TableRow>
            </TableHeader>
            <TableBody className="tabular-nums">
              {all.map((r, i) => {
                const first = i === 0 || all[i - 1].tier !== r.tier
                return (
                  <TableRow
                    key={`${r.tier}:${r.above}`}
                    className={cn(first && i > 0 && "border-t-2")}
                  >
                    <TableCell className="font-medium">
                      {first &&
                        (r.tier === null
                          ? t("prices.tiers.standard")
                          : t(`prices.tier.${r.tier as "flex"}`))}
                    </TableCell>
                    <TableCell className="text-muted-foreground">
                      {r.above === null
                        ? t("prices.tiers.base")
                        : t("prices.tiers.above", { tokens: tokens(r.above) })}
                    </TableCell>
                    <TableCell className="text-right">
                      {usd(r.prices.input, lang)}
                    </TableCell>
                    <TableCell className="text-right">
                      {usd(r.prices.output, lang)}
                    </TableCell>
                    <TableCell className="text-right">
                      {usd(r.prices.cache_read ?? r.prices.input, lang)}
                    </TableCell>
                    <TableCell className="text-right">
                      {usd(r.prices.cache_write ?? r.prices.input, lang)}
                    </TableCell>
                    {showLong && (
                      <TableCell className="text-right">
                        {usd(
                          r.prices.cache_write_long ??
                            r.prices.cache_write ??
                            r.prices.input,
                          lang
                        )}
                      </TableCell>
                    )}
                  </TableRow>
                )
              })}
            </TableBody>
          </Table>
        </div>
        <p className="text-xs text-muted-foreground">
          {t("prices.tiers.rule")}
        </p>
      </PopoverContent>
    </Popover>
  )
}
