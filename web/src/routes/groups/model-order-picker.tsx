import { useTranslation } from "react-i18next"

import { ModelPicker } from "@/components/model-picker"
import { Badge } from "@/components/ui/badge"

export const DEFAULT = "__default"

export function ModelOrderPicker({
  models,
  own,
  waiting,
  value,
  onChange,
  withDefault = true,
}: {
  models: string[]
  own: Set<string>
  waiting: Set<string>
  value: string
  onChange: (model: string) => void
  withDefault?: boolean
}) {
  const { t } = useTranslation()
  const rank = (model: string) =>
    waiting.has(model) ? 0 : own.has(model) ? 1 : 2
  const sorted = [...models].sort((a, b) => rank(a) - rank(b))
  return (
    <ModelPicker
      models={sorted}
      value={value === DEFAULT ? "" : value}
      onChange={(model) => onChange(model || DEFAULT)}
      defaultLabel={withDefault ? t("groups.form.orderDefault") : undefined}
      groupHeading={t("groups.form.orderByModel")}
      label={t("groups.form.orderFor")}
      showSelectionCheck
      renderAdornment={(model) =>
        waiting.has(model) ? (
          <Badge variant="outline" className="ml-auto text-warning">
            {t("groups.form.orderNeedsLook")}
          </Badge>
        ) : own.has(model) ? (
          <Badge variant="secondary" className="ml-auto">
            {t("groups.form.orderOwn")}
          </Badge>
        ) : null
      }
    />
  )
}
