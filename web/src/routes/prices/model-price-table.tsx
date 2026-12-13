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
  modelClassName = "min-w-56",
}: {
  end: ReactNode
  actions?: string
  modelClassName?: string
}) {
  const { t } = useTranslation()
  return (
    <TableHeader>
      <TableRow>
        <TableHead className={showFrom("sm")}>
          {t("prices.col.vendor")}
        </TableHead>
        <TableHead className={modelClassName}>
          {t("prices.col.model")}
        </TableHead>
        <TableHead className="text-right">{t("prices.col.input")}</TableHead>
        <TableHead className={cn("text-right", showFrom("sm"))}>
          {t("prices.col.output")}
        </TableHead>
        <TableHead className={cn("text-right", showFrom("md"))}>
          {t("prices.col.cacheRead")}
        </TableHead>
        <TableHead className={cn("text-right", showFrom("lg"))}>
          {t("prices.col.cacheWrite")}
        </TableHead>
        <TableHead className={showFrom("2xl")}>
          {t("prices.col.extras")}
        </TableHead>
        <TableHead className="w-0 text-center">
          {t("prices.col.capabilities")}
        </TableHead>
        <TableHead className={cn("text-right", showFrom("2xl"))}>
          {t("prices.col.usage")}
        </TableHead>
        <TableHead className="text-right">{end}</TableHead>
        {actions && <TableHead className="w-0 text-right">{actions}</TableHead>}
      </TableRow>
    </TableHeader>
  )
}

export function UnpricedModelRow({
  model,
  alias,
  modelActions,
  withheld = false,
  end,
  actions,
}: {
  model: string
  alias?: string | null
  modelActions?: ReactNode
  withheld?: boolean
  end: ReactNode
  actions?: ReactNode
}) {
  const { t } = useTranslation()
  return (
    <TableRow>
      <TableCell className={showFrom("sm")}>
        <VendorIcon name={model} vendor={vendorOfModel(model)} size="sm" />
      </TableCell>
      <TableCell>
        <div className="flex items-center gap-2">
          <VendorIcon
            name={model}
            vendor={vendorOfModel(model)}
            size="sm"
            className={onlyBelow("sm")}
          />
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
      <TableCell className="text-right text-xs text-warning">
        <span title={t("groupModels.unpricedRow")}>
          {t("groupModels.noPrice")}
        </span>
      </TableCell>
      <TableCell className={showFrom("sm")} />
      <TableCell className={showFrom("md")} />
      <TableCell className={showFrom("lg")} />
      <TableCell className={showFrom("2xl")} />
      <TableCell className="text-center text-sm text-muted-foreground">
        —
      </TableCell>
      <TableCell className={showFrom("2xl")} />
      <TableCell onClick={(e) => e.stopPropagation()}>{end}</TableCell>
      {actions && <TableCell>{actions}</TableCell>}
    </TableRow>
  )
}
