import { useState } from "react"
import { Check, Copy } from "lucide-react"
import { useTranslation } from "react-i18next"

import { cn } from "@/lib/utils"

/**
 * A small copy icon after a piece of text: copies `text`, shows a check
 * for a moment. It stops the click, so it can sit inside a clickable row
 * or link (as a span with the button role, since a button cannot hold
 * another). Shown on the row's hover (`group` on an ancestor) and on
 * keyboard focus.
 */
export function CopyText({
  text,
  label,
  className,
}: {
  text: string
  /** What is copied, for the screen reader: "Copy upstream name". */
  label: string
  className?: string
}) {
  const { t } = useTranslation()
  const [copied, setCopied] = useState(false)
  const copy = (e: React.SyntheticEvent) => {
    e.preventDefault()
    e.stopPropagation()
    void navigator.clipboard.writeText(text).then(() => {
      setCopied(true)
      setTimeout(() => setCopied(false), 1500)
    })
  }
  return (
    <span
      role="button"
      tabIndex={0}
      aria-label={copied ? t("common.copied") : label}
      title={copied ? t("common.copied") : label}
      onClick={copy}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") copy(e)
      }}
      className={cn(
        "inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-muted-foreground opacity-0 transition-opacity group-hover:opacity-100 hover:bg-muted hover:text-foreground focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none",
        copied && "text-success opacity-100",
        className
      )}
    >
      {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
    </span>
  )
}
