import type { LucideIcon } from "lucide-react"
import type { ReactNode } from "react"

import {
  Popover,
  PopoverContent,
  PopoverDescription,
  PopoverHeader,
  PopoverTitle,
  PopoverTrigger,
} from "@/components/ui/popover"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"

export function PriceDetails({
  label,
  icon: Icon,
  description,
  className,
  children,
}: {
  label: string
  icon: LucideIcon
  description?: string
  className?: string
  children: ReactNode
}) {
  return (
    <Popover>
      <Tooltip>
        <TooltipTrigger asChild>
          <PopoverTrigger asChild>
            <button
              type="button"
              aria-label={label}
              className="inline-flex size-5 shrink-0 items-center justify-center rounded-sm bg-secondary text-secondary-foreground hover:bg-accent focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring"
              onClick={(event) => event.stopPropagation()}
            >
              <Icon className="size-3" aria-hidden />
            </button>
          </PopoverTrigger>
        </TooltipTrigger>
        <TooltipContent sideOffset={4}>{label}</TooltipContent>
      </Tooltip>
      <PopoverContent
        align="start"
        className={className}
        {...(!description && { "aria-describedby": undefined })}
        onClick={(event) => event.stopPropagation()}
      >
        <PopoverHeader>
          <PopoverTitle>{label}</PopoverTitle>
          {description && (
            <PopoverDescription>{description}</PopoverDescription>
          )}
        </PopoverHeader>
        {children}
      </PopoverContent>
    </Popover>
  )
}
