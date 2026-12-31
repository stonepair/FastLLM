import type { ReactNode } from "react"
import { useTranslation } from "react-i18next"

import { Spinner } from "@/components/ui/spinner"

/** Keep the previous result in place, but never operate on it under new filters. */
export function QueryResults({
  pending,
  children,
  className,
}: {
  pending: boolean
  children: ReactNode
  className?: string
}) {
  const { t } = useTranslation()
  return (
    <div className="relative min-w-0" aria-busy={pending}>
      <div inert={pending} className={className}>
        {children}
      </div>
      {pending && (
        <div
          role="status"
          className="pointer-events-none absolute top-2 left-1/2 z-10 flex -translate-x-1/2 animate-in items-center gap-2 rounded-full border bg-background px-3 py-1 text-xs shadow-sm fill-mode-backwards [animation-delay:180ms] fade-in motion-reduce:animate-none"
        >
          <Spinner aria-hidden="true" />
          {t("common.loading")}
        </div>
      )}
    </div>
  )
}
