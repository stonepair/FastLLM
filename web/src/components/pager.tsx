/**
 * Pages for a list held in the browser: `usePages` slices it, `Pager`
 * shows where you are and moves between pages. Every console table uses
 * it, so they page alike.
 *
 * The page size is remembered per table (localStorage). Changing filters
 * leaves the page alone unless it no longer exists, so a narrowed list
 * shows its last page rather than nothing.
 */

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import {
  ChevronLeft,
  ChevronRight,
  ChevronsLeft,
  ChevronsRight,
} from "lucide-react"
import { useTranslation } from "react-i18next"

import { Button } from "@/components/ui/button"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { cn } from "@/lib/utils"

export const PAGE_SIZES = [20, 50, 100] as const
type PageSizes = readonly [number, ...number[]]

function storedSize(key: string, sizes: PageSizes): number {
  try {
    const v = Number(localStorage.getItem(`fastllm.pageSize.${key}`))
    return sizes.includes(v) ? v : sizes[0]
  } catch {
    return sizes[0]
  }
}

export type Pages<T> = {
  /** The rows of the current page. */
  rows: T[]
  /** Rows exist past those loaded (a server-paged log). */
  more: boolean
  loading: boolean
  page: number
  pages: number
  size: number
  sizes: PageSizes
  total: number
  setPage: (p: number) => void
  setSize: (s: number) => void
  /**
   * For the table's frame: keeps it the height of the tallest page seen,
   * so a short last page does not pull the pager up under the pointer.
   */
  frame: { ref: React.RefObject<HTMLDivElement | null> }
}

/**
 * The current page of `all`. `key` names the table, for remembering its
 * page size.
 */
export function usePages<T>(
  all: T[],
  key: string,
  /**
   * For a list the server pages (the logs): whether it holds more than
   * is loaded, and how to load it. Going to the last page loads more.
   */
  server?: { more: boolean; loading: boolean; load: () => void },
  /**
   * Changes when a page's rows change height without paging, e.g. rows
   * that fold open: the frame then forgets the tallest page it held.
   */
  layout?: string,
  sizes: PageSizes = PAGE_SIZES
): Pages<T> {
  const [size, setSizeState] = useState(() => storedSize(key, sizes))
  const [wanted, setPage] = useState(0)
  const pages = Math.max(1, Math.ceil(all.length / size))
  // Past the end after the list shrank: the last page instead.
  const page = Math.min(wanted, pages - 1)
  const rows = useMemo(
    () => all.slice(page * size, page * size + size),
    [all, page, size]
  )
  const more = server?.more ?? false
  // On the last loaded page while more exist: fetch them, so "next" has
  // somewhere to go.
  const atEnd = page >= pages - 1
  const loading = server?.loading ?? false
  const load = server?.load
  useEffect(() => {
    if (more && atEnd && !loading) load?.()
  }, [more, atEnd, loading, load])
  const setSize = (s: number) => {
    // Keep the first row in view.
    setPage(Math.floor((page * size) / s))
    setSizeState(s)
    try {
      localStorage.setItem(`fastllm.pageSize.${key}`, String(s))
    } catch {
      /* private mode: just this visit */
    }
  }
  // The tallest the frame has been at this page size, while there is
  // more than one page. Set on the element itself, before paint, so
  // measuring it does not render twice.
  const ref = useRef<HTMLDivElement | null>(null)
  const tallest = useRef({ size, layout, height: 0 })
  const paged = pages > 1 || more
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    if (tallest.current.size !== size || tallest.current.layout !== layout)
      tallest.current = { size, layout, height: 0 }
    el.style.minHeight = ""
    if (!paged) {
      tallest.current.height = 0
      return
    }
    tallest.current.height = Math.max(tallest.current.height, el.offsetHeight)
    el.style.minHeight = `${tallest.current.height}px`
  })
  const frame = { ref }
  return {
    frame,
    rows,
    more,
    loading: server?.loading ?? false,
    page,
    pages,
    size,
    sizes,
    total: all.length,
    setPage,
    setSize,
  }
}

/** Page-number slots: at most this many, gaps included. */
const SLOTS = 7

/**
 * The page numbers to show, always the same count of slots while the
 * number of pages stays the same: every page when they fit, else the
 * first, the last, the current one with a neighbour on each side, and
 * gaps, shifted at the ends so the count does not change. Paging then
 * moves the highlight, never the buttons.
 */
function slots(page: number, pages: number): (number | "gap")[] {
  if (pages <= SLOTS) return Array.from({ length: pages }, (_, i) => i)
  const last = pages - 1
  // Near the start: 1 2 3 4 5 … N
  if (page <= 3) return [0, 1, 2, 3, 4, "gap", last]
  // Near the end: 1 … N-4 N-3 N-2 N-1 N
  if (page >= last - 3)
    return [0, "gap", last - 4, last - 3, last - 2, last - 1, last]
  // Between: 1 … p-1 p p+1 … N
  return [0, "gap", page - 1, page, page + 1, "gap", last]
}

/**
 * Under a table: "21–40 of 135", rows per page, and page buttons. Hidden
 * while everything fits on one page of the smallest size.
 */
export function Pager<T>({
  pages: p,
  className,
}: {
  pages: Pages<T>
  className?: string
}) {
  const { t, i18n } = useTranslation()
  if (p.total <= p.sizes[0] && !p.more) return null
  // Wide enough for the largest page number, so "9" and "10" take the
  // same room.
  // Whole pixels (8 per digit, plus padding), so slots land on the same
  // pixel on every page.
  const slotWidth = `${String(p.pages).length * 8 + 20}px`
  const from = p.page * p.size + 1
  const to = Math.min(p.total, from + p.size - 1)
  const n = (x: number) => x.toLocaleString(i18n.language)
  return (
    <div
      className={cn(
        "flex flex-wrap items-center justify-between gap-x-4 gap-y-2 text-sm text-muted-foreground",
        className
      )}
    >
      <span className="whitespace-nowrap tabular-nums">
        {t(p.more ? "pager.rangeMore" : "pager.range", {
          from: n(from),
          to: n(to),
          total: n(p.total),
        })}
      </span>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <div className="flex items-center gap-2">
          <span className="hidden @xl/main:inline">{t("pager.perPage")}</span>
          <Select
            value={String(p.size)}
            onValueChange={(v) => p.setSize(Number(v))}
          >
            <SelectTrigger
              size="sm"
              className="w-20"
              aria-label={t("pager.perPage")}
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent align="end">
              <SelectGroup>
                {p.sizes.map((s) => (
                  <SelectItem key={s} value={String(s)}>
                    {s}
                  </SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
        </div>
        <nav aria-label={t("pager.label")} className="flex items-center gap-1">
          <Button
            variant="outline"
            size="icon-sm"
            className="hidden transition-none @xl/main:inline-flex"
            aria-label={t("pager.first")}
            disabled={p.page === 0}
            onClick={() => p.setPage(0)}
          >
            <ChevronsLeft />
          </Button>
          <Button
            variant="outline"
            size="icon-sm"
            className="transition-none"
            aria-label={t("pager.previous")}
            disabled={p.page === 0}
            onClick={() => p.setPage(p.page - 1)}
          >
            <ChevronLeft />
          </Button>
          {/* Page numbers on wide screens; "3 / 7" on narrow ones. Each
              slot is as wide as the longest number, keyed by position,
              and drawn without a transition: paging moves the
              highlight, never the buttons. */}
          <span className="hidden items-center gap-1 @2xl/main:flex">
            {slots(p.page, p.pages).map((x, i) =>
              x === "gap" ? (
                <span
                  key={i}
                  aria-hidden="true"
                  className="inline-flex justify-center"
                  style={{ width: slotWidth }}
                >
                  …
                </span>
              ) : (
                <Button
                  key={i}
                  variant={x === p.page ? "default" : "ghost"}
                  size="sm"
                  className="px-0 tabular-nums transition-none"
                  style={{ width: slotWidth }}
                  aria-current={x === p.page ? "page" : undefined}
                  aria-label={t("pager.page", { page: n(x + 1) })}
                  onClick={() => p.setPage(x)}
                >
                  {n(x + 1)}
                </Button>
              )
            )}
          </span>
          <span
            className="px-1 text-center tabular-nums @2xl/main:hidden"
            style={{ minWidth: `${String(p.pages).length * 2 + 3}ch` }}
          >
            {n(p.page + 1)} / {n(p.pages)}
          </span>
          <Button
            variant="outline"
            size="icon-sm"
            className="transition-none"
            aria-label={t("pager.next")}
            disabled={p.page >= p.pages - 1}
            onClick={() => p.setPage(p.page + 1)}
          >
            <ChevronRight />
          </Button>
          <Button
            variant="outline"
            size="icon-sm"
            className="hidden transition-none @xl/main:inline-flex"
            aria-label={t("pager.last")}
            disabled={p.page >= p.pages - 1}
            onClick={() => p.setPage(p.pages - 1)}
          >
            <ChevronsRight />
          </Button>
        </nav>
      </div>
    </div>
  )
}
