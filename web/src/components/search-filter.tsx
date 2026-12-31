import { useEffect, useRef, useState, type ReactNode } from "react"
import {
  useInfiniteQuery,
  type InfiniteData,
  type QueryKey,
  type UseInfiniteQueryOptions,
} from "@tanstack/react-query"
import { ChevronDown, Search } from "lucide-react"
import { useTranslation } from "react-i18next"

import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import { Separator } from "@/components/ui/separator"
import { Spinner } from "@/components/ui/spinner"
import { useDebounced } from "@/hooks/use-debounced"
import { cn } from "@/lib/utils"

/** Something to pick, as the server's search returns it. */
export type SearchHit = {
  id: number
  name: string
  /** An account's `personal` or `team`, for its icon. */
  kind?: string | null
}

/**
 * One filter dimension as a dropdown that searches on the server by
 * name, loading the next page of matches as the list scrolls to its
 * end, so it works however many values there are. Asks only while open. Several values can be picked (any of
 * them); they stay listed at the top while searching for others.
 */
export function SearchFilter<T, K extends QueryKey, P>({
  title,
  query,
  toHit,
  selected,
  onChange,
  nameOf,
  icon,
  text,
}: {
  title: string
  /** The search for `name` (`undefined` for everything), page by page. */
  query: (
    name?: string
  ) => UseInfiniteQueryOptions<T[], Error, InfiniteData<T[], unknown>, K, P>
  /** Its id and name, for what the search returns. */
  toHit: (found: T) => SearchHit
  /** Ids, as strings. */
  selected: Set<string>
  /** With the names of values picked here, by id. */
  onChange: (next: Set<string>, names: ReadonlyMap<string, string>) => void
  /** The name of a picked value not in the current matches. */
  nameOf?: (id: string) => string | undefined
  icon?: (hit: SearchHit) => ReactNode
  /** Wording of the search box and the empty list, if not the generic. */
  text?: { find?: string; noMatch?: string; none?: string }
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [name, setName] = useState("")
  const typed = useDebounced(name.trim())
  const found = useInfiniteQuery({
    ...query(typed || undefined),
    enabled: open,
  })
  const stale = typed !== name.trim() || found.isPlaceholderData
  const hits = (found.data?.pages.flat() ?? []).map(toHit)
  const find = text?.find ?? t("upstreams.filter.find", { what: title })
  // A line under the last match: in view, the next page loads.
  const list = useRef<HTMLUListElement | null>(null)
  const end = useRef<HTMLLIElement | null>(null)
  const { hasNextPage, isFetchingNextPage, fetchNextPage } = found
  useEffect(() => {
    const el = end.current
    if (!open || !el || !hasNextPage || isFetchingNextPage) return
    const seen = new IntersectionObserver(
      ([e]) => e.isIntersecting && void fetchNextPage(),
      { root: list.current, rootMargin: "64px" }
    )
    seen.observe(el)
    return () => seen.disconnect()
  }, [open, hasNextPage, isFetchingNextPage, fetchNextPage, hits.length])
  // Values picked here, so they keep their name and icon while
  // searching for others.
  const [picked, setPicked] = useState<ReadonlyMap<string, SearchHit>>(
    new Map()
  )
  const chosen = [...selected].map(
    (id): SearchHit =>
      picked.get(id) ?? { id: Number(id), name: nameOf?.(id) ?? `#${id}` }
  )
  const matches = hits.filter((h) => !selected.has(String(h.id)))

  const toggle = (h: SearchHit, on: boolean) => {
    const id = String(h.id)
    const next = new Set(selected)
    const known = new Map(picked)
    if (on) {
      next.add(id)
      known.set(id, h)
      setPicked(known)
    } else next.delete(id)
    onChange(next, namesOf(known))
  }
  const row = (h: SearchHit, on: boolean) => (
    <li key={h.id}>
      <Label className="flex cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-sm font-normal hover:bg-muted">
        <Checkbox
          disabled={!on && stale}
          checked={on}
          onCheckedChange={(v) => toggle(h, v === true)}
        />
        {icon?.(h)}
        <span className="min-w-0 flex-1 truncate">{h.name}</span>
      </Label>
    </li>
  )

  return (
    <Popover
      open={open}
      onOpenChange={(o) => {
        setOpen(o)
        if (!o) setName("")
      }}
    >
      <PopoverTrigger asChild>
        <Button
          variant="outline"
          className={cn(
            "font-normal",
            chosen.length > 0 && "border-primary/60"
          )}
        >
          {title}
          {chosen.length === 1 ? (
            <Badge variant="secondary" className="max-w-32">
              <span className="truncate">{chosen[0].name}</span>
            </Badge>
          ) : chosen.length > 1 ? (
            <Badge variant="secondary" className="tabular-nums">
              {chosen.length}
            </Badge>
          ) : null}
          <ChevronDown data-icon="inline-end" className="opacity-60" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-72 gap-0 p-0">
        <div className="relative border-b p-2">
          <Search className="pointer-events-none absolute top-1/2 left-4 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            autoFocus
            value={name}
            placeholder={find}
            aria-label={find}
            className="h-8 pl-8"
            onChange={(e) => setName(e.target.value)}
          />
          {found.isFetching && !isFetchingNextPage && (
            <Spinner className="absolute top-1/2 right-4 size-4 -translate-y-1/2 text-muted-foreground" />
          )}
        </div>
        <ul
          ref={list}
          aria-busy={found.isFetching}
          className="max-h-72 min-h-13 overflow-y-auto p-1"
        >
          {chosen.map((h) => row(h, true))}
          {chosen.length > 0 && matches.length > 0 && (
            <Separator className="my-1" />
          )}
          {matches.map((h) => row(h, false))}
          {!found.isPending && chosen.length === 0 && matches.length === 0 && (
            <li className="px-2 py-3 text-center text-sm text-muted-foreground">
              {typed
                ? (text?.noMatch ?? t("filter.noMatch"))
                : (text?.none ?? t("common.noData"))}
            </li>
          )}
          {hasNextPage && (
            <li
              ref={end}
              className="flex justify-center py-2 text-muted-foreground"
            >
              {isFetchingNextPage && <Spinner className="size-4" />}
            </li>
          )}
        </ul>
        {selected.size > 0 && (
          <>
            <Separator />
            <div className="p-1">
              <Button
                variant="ghost"
                size="sm"
                className="w-full"
                onClick={() => onChange(new Set(), namesOf(picked))}
              >
                {t("upstreams.filter.clearOne")}
              </Button>
            </div>
          </>
        )}
      </PopoverContent>
    </Popover>
  )
}

const namesOf = (hits: ReadonlyMap<string, SearchHit>) =>
  new Map([...hits].map(([id, h]) => [id, h.name]))
