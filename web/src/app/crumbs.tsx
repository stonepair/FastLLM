/**
 * The header's breadcrumb trail. A page in the sidebar is the trail's
 * root; a page under it (an API key, an upstream's editor) names itself with
 * {@link useCrumbs}, and the header shows `API keys / ci / Edit`.
 */

import { createContext, use, useEffect, useState } from "react"

/** One step under the sidebar page: its label and, unless it is the
 * current page, where it leads. */
export type Crumb = {
  label: string
  to?: string
  search?: Record<string, unknown>
}

type Ctx = {
  crumbs: Crumb[]
  set: (crumbs: Crumb[]) => void
}

const CrumbsContext = createContext<Ctx | null>(null)

export function CrumbsProvider({ children }: { children: React.ReactNode }) {
  const [crumbs, set] = useState<Crumb[]>([])
  return <CrumbsContext value={{ crumbs, set }}>{children}</CrumbsContext>
}

/** The trail below the sidebar page, set by the page showing. */
export function useCurrentCrumbs(): Crumb[] {
  return use(CrumbsContext)?.crumbs ?? []
}

/**
 * Names the steps under the sidebar page while this page shows; cleared
 * when it goes. Pass a stable value (labels only change with the data).
 */
export function useCrumbs(...crumbs: (Crumb | undefined | false)[]) {
  const ctx = use(CrumbsContext)
  const set = ctx?.set
  const key = JSON.stringify(crumbs.filter(Boolean))
  useEffect(() => {
    if (!set) return
    set(JSON.parse(key) as Crumb[])
    return () => set([])
  }, [set, key])
}
