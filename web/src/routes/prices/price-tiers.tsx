/**
 * A model's tiered prices as one grid: the standard row, its long-context
 * bands ("above 200k tokens"), then each service tier (flex, priority,
 * ultrafast) with its own bands. Opened from the price list's "tiers"
 * badge, so the list stays one line per model.
 */

import { Layers } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { ModelPrice, ModelPriceTier } from "@/api/types"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { cn } from "@/lib/utils"
import { PriceDetails } from "./price-details"
import { SPECIAL_TOKEN_RATE_FIELDS } from "./token-rate-fields"
import { TokenPrice } from "./token-price"

/** One row of token prices. */
type Prices = Pick<
  ModelPriceTier,
  | "input"
  | "output"
  | "cache_read"
  | "cache_write"
  | "cache_write_long"
  | (typeof SPECIAL_TOKEN_RATE_FIELDS)[number][0]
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

/** Service tiers, context bands, and the fast-mode multiplier. */
export function PriceTiers({
  price: p,
  currency,
}: {
  price: ModelPrice
  currency?: "USD" | "CNY"
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const tiered = hasTiers(p)
  const showTable = tiered || p.cache_write_long != null
  const all = rows(p)
  const showLong = all.some((r) => r.prices.cache_write_long != null)
  const specialColumns = SPECIAL_TOKEN_RATE_FIELDS.filter(([field]) =>
    all.some(({ prices }) => prices[field] != null)
  )
  return (
    <PriceDetails
      label={t("prices.extra.tierRates")}
      icon={Layers}
      description={
        tiered
          ? t("prices.tiers.description")
          : showTable
            ? t("prices.extra.perMillion")
            : undefined
      }
      className="w-auto max-w-[min(62rem,calc(100vw-2rem))] gap-3"
    >
      {showTable && (
        <div className="overflow-clip rounded-panel border bg-card">
          <Table className="text-xs">
            <TableHeader>
              <TableRow>
                <TableHead>{t("prices.tiers.tier")}</TableHead>
                <TableHead>{t("prices.tiers.context")}</TableHead>
                <TableHead>{t("prices.col.input")}</TableHead>
                <TableHead>{t("prices.col.output")}</TableHead>
                <TableHead>{t("prices.col.cacheRead")}</TableHead>
                <TableHead>{t("prices.col.cacheWrite")}</TableHead>
                {showLong && (
                  <TableHead>{t("prices.form.cacheWriteLong")}</TableHead>
                )}
                {specialColumns.map(([field, label]) => (
                  <TableHead key={field}>
                    {t(`prices.catalog.rate.${label}`)}
                  </TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody className="tabular-nums">
              {all.map((r, i) => {
                const first = i === 0 || all[i - 1].tier !== r.tier
                const fallback = {
                  input_audio: r.prices.input,
                  output_audio: r.prices.output,
                  cache_read_audio: r.prices.cache_read ?? r.prices.input,
                  input_image: r.prices.input,
                  output_image: r.prices.output,
                  cache_read_image: r.prices.cache_read ?? r.prices.input,
                  reasoning: r.prices.output,
                }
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
                    <TableCell>
                      <TokenPrice
                        amount={r.prices.input}
                        lang={lang}
                        currency={currency}
                      />
                    </TableCell>
                    <TableCell>
                      <TokenPrice
                        amount={r.prices.output}
                        lang={lang}
                        currency={currency}
                      />
                    </TableCell>
                    <TableCell>
                      <TokenPrice
                        amount={r.prices.cache_read ?? r.prices.input}
                        lang={lang}
                        currency={currency}
                      />
                    </TableCell>
                    <TableCell>
                      <TokenPrice
                        amount={r.prices.cache_write ?? r.prices.input}
                        lang={lang}
                        currency={currency}
                      />
                    </TableCell>
                    {showLong && (
                      <TableCell>
                        <TokenPrice
                          amount={
                            r.prices.cache_write_long ??
                            r.prices.cache_write ??
                            r.prices.input
                          }
                          lang={lang}
                          currency={currency}
                        />
                      </TableCell>
                    )}
                    {specialColumns.map(([field]) => (
                      <TableCell key={field}>
                        <TokenPrice
                          amount={r.prices[field] ?? fallback[field]}
                          lang={lang}
                          currency={currency}
                        />
                      </TableCell>
                    ))}
                  </TableRow>
                )
              })}
            </TableBody>
          </Table>
        </div>
      )}
      {tiered && (
        <p className="text-xs text-muted-foreground">
          {t("prices.tiers.rule")}
        </p>
      )}
      {p.fast_ratio != null && (
        <p className="text-xs">
          {t("prices.extra.fast", { ratio: p.fast_ratio / 1_000_000 })}
        </p>
      )}
    </PriceDetails>
  )
}
