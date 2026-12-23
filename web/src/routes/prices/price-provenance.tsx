import { useTranslation } from "react-i18next"

import type { ModelPriceEvidence } from "@/api/types"
import {
  Popover,
  PopoverContent,
  PopoverDescription,
  PopoverHeader,
  PopoverTitle,
  PopoverTrigger,
} from "@/components/ui/popover"
import { cn } from "@/lib/utils"
import { SPECIAL_TOKEN_RATE_FIELDS } from "./token-rate-fields"
import { TokenPrice } from "./token-price"

const FIELDS = [
  ["input", "input"],
  ["output", "output"],
  ["cache_read", "cacheRead"],
  ["cache_write", "cacheWrite"],
  ...SPECIAL_TOKEN_RATE_FIELDS,
] as const

export function PriceProvenance({
  evidence,
  vendor,
}: {
  evidence: ModelPriceEvidence
  vendor: string
}) {
  const { t, i18n } = useTranslation()
  const check = evidence.models_dev
  const status = check?.result ?? "single"
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          onClick={(event) => event.stopPropagation()}
          className="w-fit max-w-full truncate rounded-sm text-left text-sm hover:underline focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
          aria-label={t("prices.evidence.open", { vendor })}
        >
          {vendor}
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        className="w-96 max-w-[calc(100vw-2rem)]"
        onClick={(event) => event.stopPropagation()}
      >
        <PopoverHeader>
          <PopoverTitle>{t("prices.evidence.title")}</PopoverTitle>
          <PopoverDescription>
            {t(`prices.evidence.description.${status}`)}
          </PopoverDescription>
        </PopoverHeader>
        <div className="space-y-2 text-xs">
          <div>
            <a
              href="https://models.litellm.ai/"
              target="_blank"
              rel="noreferrer"
              className="font-medium underline-offset-2 hover:underline"
            >
              LiteLLM
            </a>
            <div className="font-mono wrap-anywhere text-muted-foreground">
              {evidence.litellm_model}
            </div>
          </div>
          {check && (
            <div className="space-y-1.5">
              <div>
                <a
                  href="https://models.dev/"
                  target="_blank"
                  rel="noreferrer"
                  className="font-medium underline-offset-2 hover:underline"
                >
                  Models.dev
                </a>
                <div className="font-mono wrap-anywhere text-muted-foreground">
                  {check.provider}/{check.model}
                </div>
              </div>
              <table className="w-full tabular-nums">
                <thead className="text-left text-muted-foreground">
                  <tr>
                    <th scope="col">
                      <span className="sr-only">
                        {t("prices.evidence.rate")}
                      </span>
                    </th>
                    <th scope="col" className="pb-1 font-medium">
                      LiteLLM
                    </th>
                    <th scope="col" className="pb-1 font-medium">
                      Models.dev
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {FIELDS.map(([key, label]) => {
                    const amount = check.rates[key]
                    if (amount == null) return null
                    const primary = check.primary_rates[key]
                    return (
                      <tr
                        key={key}
                        className={cn(
                          status === "conflict" &&
                            check.differences.includes(key) &&
                            "text-warning"
                        )}
                      >
                        <th
                          scope="row"
                          className="py-0.5 pr-2 text-left font-normal"
                        >
                          {t(`prices.catalog.rate.${label}`)}
                          {primary == null && (
                            <span className="ml-1 text-muted-foreground">
                              {t(
                                check.supplemented.includes(key)
                                  ? "prices.evidence.supplemented"
                                  : "prices.evidence.reference"
                              )}
                            </span>
                          )}
                        </th>
                        <td>
                          <TokenPrice amount={primary} lang={i18n.language} />
                        </td>
                        <td>
                          <TokenPrice amount={amount} lang={i18n.language} />
                        </td>
                      </tr>
                    )
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </PopoverContent>
    </Popover>
  )
}
