import { useTranslation } from "react-i18next"

import { Badge } from "@/components/ui/badge"
import { ratio } from "@/lib/format"
import { cn } from "@/lib/utils"

/** The multiplier as a capsule: plain at 1×, accented when it differs. */
export function RatioBadge({ ppm }: { ppm: number }) {
  const { t } = useTranslation()
  if (ppm === 0)
    return (
      <Badge
        variant="outline"
        className="border-0 tone-success ring-1 ring-inset"
      >
        {t("groups.ratioFree")}
      </Badge>
    )
  if (ppm === 1_000_000)
    return (
      <Badge variant="outline" className="text-muted-foreground tabular-nums">
        {t("groups.ratioBase")}
      </Badge>
    )
  return (
    <Badge
      variant="outline"
      className={cn(
        "tabular-nums",
        "border-0 ring-1 ring-inset",
        ppm > 1_000_000 ? "tone-warning" : "tone-success"
      )}
    >
      {ratio(ppm)}
    </Badge>
  )
}
