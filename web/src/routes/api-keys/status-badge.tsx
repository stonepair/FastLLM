import { useTranslation } from "react-i18next"

import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { cn } from "@/lib/utils"
import { type Status, TONE } from "./api-key-status"

/** A API key's status as a badge; its tooltip says what it means. */
export function StatusBadge({ status }: { status: Status }) {
  const { t } = useTranslation()
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span
          className={cn(
            "inline-flex h-5 items-center gap-1 rounded-md px-1.5 text-xs font-medium whitespace-nowrap ring-1 ring-inset",
            TONE[status]
          )}
        >
          <span
            aria-hidden="true"
            className="size-1.5 rounded-full bg-current opacity-80"
          />
          {t(`apiKeys.status.${status}`)}
        </span>
      </TooltipTrigger>
      <TooltipContent className="max-w-xs">
        {t(`apiKeys.statusHint.${status}`)}
      </TooltipContent>
    </Tooltip>
  )
}
