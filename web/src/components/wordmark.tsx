import { cn } from "cn"

import logo from "@/assets/brand/fastllm-logo.svg?url"
import mark from "@/assets/brand/fastllm-mark.svg?url"

export function Wordmark({
  collapsed = false,
  className,
}: {
  collapsed?: boolean
  className?: string
}) {
  return (
    <img
      src={collapsed ? mark : logo}
      alt="FastLLM"
      className={cn("h-6 w-auto shrink-0 select-none dark:invert", className)}
    />
  )
}
