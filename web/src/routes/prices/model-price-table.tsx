import type { ReactNode } from "react"
import { useTranslation } from "react-i18next"

import type { SupplierModelState } from "@/api/types"
import { onlyBelow, showFrom } from "@/components/responsive"
import {
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { cn } from "@/lib/utils"
import { CAPABILITIES } from "./filters"
import {
  CapabilityBadges,
  UpstreamModelMetadata,
  type UpstreamModelMeta,
} from "./price-row"
import {
  columnRates,
  QuoteRates,
  SupplierModelMeta,
  type QuoteRow,
} from "./supplier-quotes"
import { quoteColumns } from "./supplier-rate-display"

const quoteVisibility = [
  undefined,
  showFrom("sm"),
  showFrom("md"),
  showFrom("lg"),
  showFrom("xl"),
]

export function ModelPriceTableHead({
  end,
  actions,
  vendorLabel,
}: {
  end?: ReactNode
  actions?: string
  vendorLabel?: string
}) {
  const { t } = useTranslation()
  return (
    <TableHeader>
      <TableRow>
        <TableHead>{vendorLabel ?? t("prices.col.vendor")}</TableHead>
        <TableHead className="min-w-28 @lg/main:min-w-56">
          {t("prices.col.model")}
        </TableHead>
        <TableHead className="w-0">{t("prices.col.capabilities")}</TableHead>
        <TableHead>{t("prices.col.input")}</TableHead>
        <TableHead className={showFrom("sm")}>
          {t("prices.col.output")}
        </TableHead>
        <TableHead className={showFrom("md")}>
          {t("prices.col.cacheRead")}
        </TableHead>
        <TableHead className={showFrom("lg")}>
          {t("prices.col.cacheWrite")}
        </TableHead>
        <TableHead className={showFrom("xl")}>
          {t("prices.col.extras")}
        </TableHead>
        {end !== undefined && (
          <TableHead className="text-right">{end}</TableHead>
        )}
        {actions && <TableHead className="w-0 text-right">{actions}</TableHead>}
      </TableRow>
    </TableHeader>
  )
}

export function UnpricedModelRow({
  model,
  alias,
  modelActions,
  vendorCell,
  upstreamModelMeta,
  withheld = false,
  unmatched = false,
  supplierState,
  quote,
  end,
  actions,
}: {
  model: string
  alias?: string | null
  modelActions?: ReactNode
  vendorCell: ReactNode
  upstreamModelMeta?: UpstreamModelMeta
  withheld?: boolean
  unmatched?: boolean
  supplierState?: SupplierModelState
  quote?: QuoteRow
  end?: ReactNode
  actions?: ReactNode
}) {
  const { t } = useTranslation()
  return (
    <TableRow>
      <TableCell>{vendorCell}</TableCell>
      <TableCell>
        <div className="flex min-w-0 flex-col">
          <div className="group flex items-center gap-1">
            <span
              title={
                quote && alias
                  ? t("upstreamDetail.sentAs", { model: alias })
                  : undefined
              }
              className={cn(
                "font-mono text-sm whitespace-nowrap",
                withheld && "text-muted-foreground line-through"
              )}
            >
              {model}
            </span>
            {modelActions}
          </div>
          {upstreamModelMeta ? (
            <UpstreamModelMetadata {...upstreamModelMeta} />
          ) : (
            quote && <SupplierModelMeta quote={quote} />
          )}
          {alias && !quote && (
            <span className="font-mono text-xs whitespace-nowrap text-muted-foreground">
              {t("upstreamDetail.sentAs", { model: alias })}
            </span>
          )}
        </div>
      </TableCell>
      {quote ? (
        <>
          <TableCell>
            <CapabilityBadges
              capabilities={CAPABILITIES.filter((capability) =>
                quote.capabilities.includes(capability)
              )}
            />
          </TableCell>
          {quoteColumns.map((column, index) => (
            <TableCell key={column} className={quoteVisibility[index]}>
              <QuoteRates
                column={column}
                scope={quote.scope}
                rates={columnRates(quote, column)}
              />
              {column === "input" && (
                <div className={cn("mt-1", onlyBelow("xl"))}>
                  <QuoteRates
                    column="extras"
                    scope={quote.scope}
                    rates={columnRates(quote, "extras")}
                  />
                </div>
              )}
            </TableCell>
          ))}
        </>
      ) : (
        <>
          <TableCell className="text-sm text-muted-foreground">—</TableCell>
          <TableCell className="text-xs text-warning">
            {supplierState ? (
              <a
                className="whitespace-nowrap underline decoration-dotted underline-offset-4"
                href="https://help.aliyun.com/zh/model-studio/model-depreciation"
                target="_blank"
                rel="noreferrer"
              >
                {t(
                  supplierState === "retired"
                    ? "groupModels.supplierRetired"
                    : "groupModels.supplierClosedToNewCalls"
                )}
              </a>
            ) : (
              <span
                title={unmatched ? undefined : t("groupModels.unpricedRow")}
              >
                {t(
                  unmatched
                    ? "groupModels.noMatchingQuote"
                    : "groupModels.noPrice"
                )}
              </span>
            )}
          </TableCell>
          <TableCell className={showFrom("sm")} />
          <TableCell className={showFrom("md")} />
          <TableCell className={showFrom("lg")} />
          <TableCell className={showFrom("xl")} />
        </>
      )}
      {end !== undefined && (
        <TableCell onClick={(e) => e.stopPropagation()}>{end}</TableCell>
      )}
      {actions && <TableCell>{actions}</TableCell>}
    </TableRow>
  )
}
