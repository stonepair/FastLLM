import type { ReactNode } from "react"
import { useTranslation } from "react-i18next"

import { onlyBelow, showFrom } from "@/components/responsive"
import {
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { VendorIcon } from "@/components/vendor-icon"
import { cn } from "@/lib/utils"
import { vendorOfModel } from "@/lib/vendors"

export function ModelPriceTableHead({
  end,
  actions,
  vendorLabel,
  modelClassName = "min-w-56",
}: {
  end?: ReactNode
  actions?: string
  vendorLabel?: string
  modelClassName?: string
}) {
  const { t } = useTranslation()
  return (
    <TableHeader>
      <TableRow>
        <TableHead className={showFrom("sm")}>
          {vendorLabel ?? t("prices.col.vendor")}
        </TableHead>
        <TableHead className={modelClassName}>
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
  withheld = false,
  unmatched = false,
  end,
  actions,
}: {
  model: string
  alias?: string | null
  modelActions?: ReactNode
  vendorCell?: ReactNode
  withheld?: boolean
  unmatched?: boolean
  end?: ReactNode
  actions?: ReactNode
}) {
  const { t } = useTranslation()
  return (
    <TableRow>
      <TableCell className={showFrom("sm")}>
        {vendorCell ?? (
          <VendorIcon name={model} vendor={vendorOfModel(model)} size="sm" />
        )}
      </TableCell>
      <TableCell>
        <div className="flex items-center gap-2">
          {vendorCell ? (
            <div className={onlyBelow("sm")}>{vendorCell}</div>
          ) : (
            <VendorIcon
              name={model}
              vendor={vendorOfModel(model)}
              size="sm"
              className={onlyBelow("sm")}
            />
          )}
          <div className="flex min-w-0 flex-col">
            <div className="group flex items-center gap-1">
              <span
                className={cn(
                  "font-mono text-sm wrap-anywhere whitespace-normal",
                  withheld && "text-muted-foreground line-through"
                )}
              >
                {model}
              </span>
              {modelActions}
            </div>
            {alias && (
              <span className="font-mono text-xs wrap-anywhere whitespace-normal text-muted-foreground">
                {t("upstreamDetail.sentAs", { model: alias })}
              </span>
            )}
          </div>
        </div>
      </TableCell>
      <TableCell className="text-sm text-muted-foreground">—</TableCell>
      <TableCell className="text-xs text-warning">
        <span title={unmatched ? undefined : t("groupModels.unpricedRow")}>
          {t(unmatched ? "groupModels.noMatchingQuote" : "groupModels.noPrice")}
        </span>
      </TableCell>
      <TableCell className={showFrom("sm")} />
      <TableCell className={showFrom("md")} />
      <TableCell className={showFrom("lg")} />
      <TableCell className={showFrom("xl")} />
      {end !== undefined && (
        <TableCell onClick={(e) => e.stopPropagation()}>{end}</TableCell>
      )}
      {actions && <TableCell>{actions}</TableCell>}
    </TableRow>
  )
}
